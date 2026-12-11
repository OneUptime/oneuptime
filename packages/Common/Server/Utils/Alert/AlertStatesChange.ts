import Alert from "../../../Models/DatabaseModels/Alert";
import AIRun from "../../../Models/DatabaseModels/AIRun";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import AlertStateTimeline from "../../../Models/DatabaseModels/AlertStateTimeline";
import FormSubmission from "../../../Models/DatabaseModels/FormSubmission";
import WorkspaceLiveMessage from "../../../Models/DatabaseModels/WorkspaceLiveMessage";
import AIRunStatus from "../../../Types/AI/AIRunStatus";
import AIRunType from "../../../Types/AI/AIRunType";
import Color from "../../../Types/Color";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import OneUptimeDate from "../../../Types/Date";
import BadDataException from "../../../Types/Exception/BadDataException";
import FormTargetType from "../../../Types/Form/FormTargetType";
import ObjectID from "../../../Types/ObjectID";
import NotificationRuleEventType from "../../../Types/Workspace/NotificationRules/EventType";
import NotificationRuleUpdates, {
  NotificationRuleUpdateKind,
} from "../../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import { WorkspaceLiveMessageAnnouncementRecordType } from "../../../Types/Workspace/WorkspaceLiveMessageKey";
import AcknowledgedStateUtil from "../../../Utils/AcknowledgedState";
import { STATE_CHANGED_BY_EPISODE } from "../../../Utils/Monitor/StatusChangeNotes";
import ArrayUtil from "../../../Utils/Array";
import FeedMarkdown, {
  MarkdownText,
  mdText,
} from "../../../Utils/Markdown/FeedMarkdown";
import ResolvedStateUtil from "../../../Utils/ResolvedState";
import StateMoveUtil, { StateMoveRecord } from "../../../Utils/StateMove";
import { StateListType } from "../../../Utils/StateOrder";
import { SemaphoreMutex } from "../../Infrastructure/Semaphore";
import AIRunService from "../../Services/AIRunService";
import AlertFeedService, {
  AlertStateChangeFeedItem,
} from "../../Services/AlertFeedService";
import AlertMeasurementValueService from "../../Services/AlertMeasurementValueService";
import AlertService from "../../Services/AlertService";
import AlertStateService from "../../Services/AlertStateService";
import AlertStateTimelineService from "../../Services/AlertStateTimelineService";
import FormSubmissionService from "../../Services/FormSubmissionService";
import WorkspaceLiveMessageService from "../../Services/WorkspaceLiveMessageService";
import WorkspaceNotificationRuleService, {
  NotificationFor,
  WorkspaceMarkdownNotification,
  WorkspaceMarkdownNotificationOfMany,
} from "../../Services/WorkspaceNotificationRuleService";
import QueryHelper from "../../Types/Database/QueryHelper";
import EpisodeAutoAcknowledge from "../Episode/EpisodeAutoAcknowledge";
import InvestigationGrader from "../AI/SRE/InvestigationGrader";
import FormFollowUp from "../Form/FormFollowUp";
import logger, { LogAttributes } from "../Logger";
import OnCallAcknowledgementTimeout from "../OnCall/OnCallAcknowledgementTimeout";
import { CreatedRecordType } from "../RecordCreatedFollowUp/RecordCreatedFollowUp";
import RecordStateChangeFollowUp from "../RecordCreatedFollowUp/RecordStateChangeFollowUp";
import StateChangeFeedEmoji from "../StateChangeFeedEmoji";
import StateChangeLock from "../StateChangeLock";
import CaptureSpan from "../Telemetry/CaptureSpan";
import WorkspaceRecordAnnouncementCard from "../Workspace/LiveMessages/WorkspaceRecordAnnouncementCard";
import WorkspaceChannelTopic from "../Workspace/WorkspaceChannelTopic";

/*
 * ALERTS MOVED INTO ONE STATE TOGETHER, BY ONEUPTIME (issue #12329).
 *
 * An episode's state change is carried over to the alerts in it, and an
 * incident's to the alerts linked to it. Each alert used to be moved on its
 * own, as a person's change moves one: a row of its state timeline, some
 * twenty statements, a Valkey lock and a post to Slack and Microsoft Teams
 * each. Resolving an episode of 1,000 alerts ran some 20,000 statements in
 * the request or job that resolved it, and posted 1,000 times.
 *
 * Here they are moved CHUNK_SIZE at a time. For each chunk:
 *
 *   - each alert's own lock (StateChangeLock), the one every change of its
 *     state takes, taken in the order of the alerts' ids, so two moves of
 *     overlapping alerts never wait for each other: a change made at the
 *     same moment - a monitor resolving one of them - comes before or after,
 *     never between;
 *   - one read of their open timeline rows. Each alert is held to the rule
 *     its own timeline holds it to (Common/Utils/StateMove): one in that
 *     state already, or past it, is left where it is;
 *   - one INSERT of their new rows - each starting now, as OneUptime, with
 *     the cause given and nobody notified - one UPDATE ending the rows before
 *     them where the new ones start, and one UPDATE of the alerts' current
 *     state, whose hooks run as for one alert's (the audit log, workflows,
 *     open dashboards, the monitors that raised them);
 *   - one INSERT of their feed entries, worded as an alert's own change
 *     words it, and posted to no channel the alerts share: their episode or
 *     incident says how many moved, once, where it is posted (#12682), and
 *     once it has moved them all, a channel their rules name that does not
 *     hear it is told of them in one message (tellSharedChannels, #12717);
 *   - the on-call policies that page again after an acknowledgement
 *     (OnCallAcknowledgementTimeout): their clocks started or stopped, with
 *     one read of their runs.
 *
 * What else follows an alert's move runs afterwards (followUp),
 * FOLLOW_UP_CONCURRENCY alerts at a time, and only for the alerts it
 * concerns, which one read each finds: its own channels - those OneUptime
 * created for it - told of its move as its own move tells them, and at its
 * last state archived (#12682); its metrics and measurements worked out
 * again; the card its Slack or Microsoft Teams message shows; the people
 * following the form request it came from; OneUptime AI's grading of its
 * investigation, when the move resolves it.
 *
 * An alert whose timeline is not as a move expects - no open row, more than
 * one, one dated after now, a state the project's list does not hold yet -
 * or that has state changes waiting to be posted in its line
 * (RecordStateChangeFollowUp), is moved on its own, as it always was.
 */

// How many alerts one set of statements moves.
const CHUNK_SIZE: number = 500;

// How many alerts' follow-ups run at once.
const FOLLOW_UP_CONCURRENCY: number = 5;

// The lock every change of an alert's state takes (AlertStateTimelineService.onBeforeCreate).
const ALERT_STATE_CHANGE_LOCK: string = "AlertStateTimeline.create";

// An alert moved together with others, as what is said of its move names it.
export interface AlertMovedTogether {
  alertId: ObjectID;
  // The state it moved from: whether the move resolved it.
  previousStateId: ObjectID;
  // "ALR-5", "#5".
  numberDisplay: string;
  // Its page in the Dashboard.
  link: string;
}

/*
 * The episode or incident whose state change moved alerts, as the channels
 * that hear of the alerts but not of it are told (tellSharedChannels).
 */
export interface AlertsMovedWith {
  notificationFor: NotificationFor;
  // How the message names it: "Episode #12", "Incident INC-42".
  displayName: string;
  // Its page in the Dashboard.
  link: string;
  /*
   * How its own post of the change - which counts the alerts it moved - is
   * posted: a channel or chat it goes to is not told of the alerts again.
   * Null when it is not posted (its first state): none is left out then.
   */
  postedAs: { updateKinds: Array<NotificationRuleUpdateKind> } | null;
}

export interface AlertStatesChangeResult {
  // The alerts moved together, in the order given.
  movedAlertIds: Array<ObjectID>;
  // The same alerts, as what is said of their move names them.
  movedAlerts: Array<AlertMovedTogether>;
  // The alerts moved on their own, in the order given.
  movedAloneAlertIds: Array<ObjectID>;
  // The alerts that could not be moved: each logged.
  failedAlertIds: Array<ObjectID>;
  /*
   * What follows the moves - metrics, cards, follow-ups, archives - running
   * on its own: done when it settles, and never failing.
   */
  followUp: Promise<void>;
}

// What the moves need of the state the alerts move into.
interface TargetState {
  id: ObjectID;
  name: string;
  color: Color | undefined;
  emoji: string;
  isResolved: boolean;
  isAcknowledged: boolean;
  // The project's last state, which archives an alert's own channels.
  isLast: boolean;
  // The project's states, top first: the rule each move is held to.
  states: Array<AlertState>;
}

// An alert a chunk moves together with the others, and the row it moves from.
interface PlannedMove {
  alertId: ObjectID;
  previousRowId: ObjectID;
  previousStateId: ObjectID;
}

// What the follow-ups need of an alert moved together with the others.
interface MovedAlert extends AlertMovedTogether {
  hasOwnChannels: boolean;
}

interface ChunkResult {
  moved: Array<MovedAlert>;
  movedAlone: Array<ObjectID>;
  failed: Array<ObjectID>;
}

interface TakenLock {
  alertId: ObjectID;
  lock: SemaphoreMutex | null;
}

// An alert's move, as the channels its rules name are told of it together.
interface SharedChannelsMessage extends WorkspaceMarkdownNotificationOfMany {
  alert: AlertMovedTogether;
}

export default class AlertStatesChange {
  public static readonly CHUNK_SIZE: number = CHUNK_SIZE;

  /*
   * How many alerts a message about several names (getMarkdownOfMany): the
   * rest it counts. Twenty links fit Slack's 3,000 characters a section,
   * Teams's card and a phone's screen, as a monitor's message's do.
   */
  public static readonly ALERTS_NAMED: number = 20;

  /*
   * Moves the alerts into `alertStateId` as OneUptime, with `rootCause` as
   * the reason each timeline row and feed entry gives: no person is
   * credited, and nobody is notified. Throws only when the state is not the
   * project's; an alert, or a chunk of them, that cannot be moved is logged,
   * and the others go on.
   */
  @CaptureSpan()
  public static async change(data: {
    projectId: ObjectID;
    alertStateId: ObjectID;
    alertIds: Array<ObjectID>;
    rootCause: string;
  }): Promise<AlertStatesChangeResult> {
    const result: AlertStatesChangeResult = {
      movedAlertIds: [],
      movedAlerts: [],
      movedAloneAlertIds: [],
      failedAlertIds: [],
      followUp: Promise.resolve(),
    };

    const alertIds: Array<ObjectID> = this.withoutRepeats(data.alertIds);

    if (alertIds.length === 0) {
      return result;
    }

    const target: TargetState = await this.readTargetState({
      projectId: data.projectId,
      alertStateId: data.alertStateId,
    });

    const moved: Array<MovedAlert> = [];

    for (let index: number = 0; index < alertIds.length; index += CHUNK_SIZE) {
      const chunk: ChunkResult = await this.changeChunk({
        projectId: data.projectId,
        target: target,
        rootCause: data.rootCause,
        alertIds: alertIds.slice(index, index + CHUNK_SIZE),
      });

      moved.push(...chunk.moved);
      result.movedAloneAlertIds.push(...chunk.movedAlone);
      result.failedAlertIds.push(...chunk.failed);
    }

    result.movedAlertIds = moved.map((alert: MovedAlert): ObjectID => {
      return alert.alertId;
    });

    result.movedAlerts = moved.map((alert: MovedAlert): AlertMovedTogether => {
      return {
        alertId: alert.alertId,
        previousStateId: alert.previousStateId,
        numberDisplay: alert.numberDisplay,
        link: alert.link,
      };
    });

    if (moved.length > 0) {
      result.followUp = this.followUp({
        projectId: data.projectId,
        target: target,
        moved: moved,
        rootCause: data.rootCause,
      }).catch((error: unknown) => {
        logger.error(
          `Could not finish what follows ${moved.length} alerts moved together into a new state: ${error}`,
          { projectId: data.projectId.toString() } as LogAttributes,
        );
      });
    }

    return result;
  }

  /*
   * THE CHANNELS THAT HEAR OF THE ALERTS, BUT NOT OF WHAT MOVED THEM
   * (#12717).
   *
   * An episode's or incident's own post counts the alerts its change moved
   * (#12682), and each alert's own channel hears of its own move
   * (tellOwnChannels). A channel your alert rules name - #alerts - heard
   * neither when no episode or incident rule names it too: it heard the
   * alerts open, and never that they were resolved. Here each such channel
   * and chat is told once of the alerts it would have heard of
   * (WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotificationsTogether):
   * of one alert, by that alert's own line; of several, in one message that
   * names the first ALERTS_NAMED and counts the rest. Called once the change
   * has moved every alert it moves - every page of an episode's, every link
   * of an incident's - so a channel is told once however many there are:
   *
   *   - only the channels and chats the alerts' rules name: their own
   *     channels are told apart, and no rule opens one for this;
   *   - not one that hears the episode's or incident's own post of the
   *     change (movedWith.postedAs), which counts the alerts already;
   *   - each where a rule wants the update it is - resolving them, or any
   *     other state change - as its own move would be;
   *   - of no alert whose Created message is not out yet - one of a storm,
   *     moved before it was announced: that message, posted later, shows it
   *     as it is by then.
   *
   * Asked first, once: whether any of the project's alert rules posts to an
   * existing channel or a chat. Without one - most projects - no alert is
   * read for this. Never throws: what cannot be told is logged.
   */
  @CaptureSpan()
  public static async tellSharedChannels(data: {
    projectId: ObjectID;
    alertStateId: ObjectID;
    alerts: Array<AlertMovedTogether>;
    movedWith: AlertsMovedWith;
  }): Promise<void> {
    if (data.alerts.length === 0) {
      return;
    }

    try {
      if (
        !(await WorkspaceNotificationRuleService.hasRulesPostingToSharedChannels(
          {
            projectId: data.projectId,
            eventType: NotificationRuleEventType.Alert,
          },
        ))
      ) {
        return;
      }

      const target: TargetState = await this.readTargetState({
        projectId: data.projectId,
        alertStateId: data.alertStateId,
      });

      await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotificationsTogether<SharedChannelsMessage>(
        {
          projectId: data.projectId,
          notifications: data.alerts.map(
            (alert: AlertMovedTogether): SharedChannelsMessage => {
              return {
                alert: alert,
                sayTogetherAs: this.keyOf(target.id),
                notification: this.getMoveMessage({
                  projectId: data.projectId,
                  target: target,
                  alert: alert,
                }),
              };
            },
          ),
          getMarkdownOfMany: (
            messages: Array<SharedChannelsMessage>,
          ): string => {
            return this.getMarkdownOfMany({
              stateEmoji: target.emoji,
              stateName: target.name,
              alerts: messages.map(
                (message: SharedChannelsMessage): AlertMovedTogether => {
                  return message.alert;
                },
              ),
              movedWith: data.movedWith,
            });
          },
          sharedChannelsOnly: true,
          ...(data.movedWith.postedAs
            ? {
                exceptWhereHeard: {
                  notificationFor: data.movedWith.notificationFor,
                  updateKinds: data.movedWith.postedAs.updateKinds,
                },
              }
            : {}),
          skipRecordsNotAnnounced: true,
        },
      );
    } catch (error) {
      logger.error(
        `Could not tell the channels that hear of ${data.alerts.length} alerts moved together into a new state: ${error}`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
    }
  }

  /*
   * The moves of several alerts one change took into one state, as a
   * channel that hears of them, and not of what moved them, reads them
   * (tellSharedChannels), in the order they were moved:
   *
   *   ✅ Changed the State of **1000 Alerts** to **Resolved** with
   *   **[Episode #12](…)**:
   *   - [Alert #1](…)
   *   …
   *   _And 980 more._
   *
   * Alerts are named by their numbers, never their titles: a private
   * alert's title is not posted where its audience may not read.
   */
  public static getMarkdownOfMany(data: {
    stateEmoji: string;
    stateName: string;
    alerts: Array<AlertMovedTogether>;
    movedWith: Pick<AlertsMovedWith, "displayName" | "link">;
  }): string {
    const named: Array<AlertMovedTogether> = data.alerts.slice(
      0,
      this.ALERTS_NAMED,
    );

    const links: Array<MarkdownText> = named.map(
      (alert: AlertMovedTogether): MarkdownText => {
        return FeedMarkdown.link(`Alert ${alert.numberDisplay}`, alert.link);
      },
    );

    let markdown: string =
      mdText`${data.stateEmoji} Changed the State of **${data.alerts.length} ${
        data.alerts.length === 1 ? "Alert" : "Alerts"
      }** to **${data.stateName}** with **${FeedMarkdown.link(
        data.movedWith.displayName,
        data.movedWith.link,
      )}**:\n${FeedMarkdown.bulletList(links)}`.toString();

    const notNamed: number = data.alerts.length - named.length;

    if (notNamed > 0) {
      markdown += mdText`\n\n_And ${notNamed} more._`.toString();
    }

    return markdown;
  }

  // Each alert once, where it is first named.
  private static withoutRepeats(alertIds: Array<ObjectID>): Array<ObjectID> {
    const seen: Set<string> = new Set<string>();

    return alertIds.filter((alertId: ObjectID): boolean => {
      const key: string = this.keyOf(alertId);

      if (seen.has(key)) {
        return false;
      }

      seen.add(key);
      return true;
    });
  }

  private static async readTargetState(data: {
    projectId: ObjectID;
    alertStateId: ObjectID;
  }): Promise<TargetState> {
    const [states, state] = await Promise.all([
      // The project's list, read again should it not hold the state yet.
      AlertStateService.getAllAlertStatesHaving({
        projectId: data.projectId,
        stateId: data.alertStateId,
      }),
      // Its name and colour, for the feed: the list keeps neither.
      AlertStateService.findOneBy({
        query: {
          _id: data.alertStateId,
          projectId: data.projectId,
        },
        select: {
          _id: true,
          name: true,
          color: true,
          isCreatedState: true,
        },
        props: { isRoot: true },
      }),
    ]);

    if (!state) {
      throw new BadDataException(
        "The alert state to move the alerts into is not one of this project's.",
      );
    }

    const isResolved: boolean = ResolvedStateUtil.isResolved({
      list: StateListType.AlertState,
      states: states,
      stateId: data.alertStateId,
    });

    const isAcknowledged: boolean = AcknowledgedStateUtil.isAcknowledged({
      list: StateListType.AlertState,
      states: states,
      stateId: data.alertStateId,
    });

    const last: AlertState | undefined = states[states.length - 1];

    return {
      id: data.alertStateId,
      name: state.name || "",
      color: state.color,
      emoji: StateChangeFeedEmoji.get({
        isResolved: isResolved,
        isAcknowledged: isAcknowledged,
        isCreatedState: Boolean(state.isCreatedState),
      }),
      isResolved: isResolved,
      isAcknowledged: isAcknowledged,
      isLast: Boolean(
        last?.id && this.keyOf(last.id) === this.keyOf(data.alertStateId),
      ),
      states: states,
    };
  }

  private static async changeChunk(data: {
    projectId: ObjectID;
    target: TargetState;
    rootCause: string;
    alertIds: Array<ObjectID>;
  }): Promise<ChunkResult> {
    const now: Date = OneUptimeDate.getCurrentDate();
    const locks: Array<TakenLock> = await this.takeLocks(
      data.projectId,
      data.alertIds,
    );

    let moves: Array<PlannedMove> = [];
    let alone: Array<ObjectID> = [];

    try {
      const plan: { moves: Array<PlannedMove>; alone: Array<ObjectID> } =
        await this.planMoves({
          projectId: data.projectId,
          target: data.target,
          alertIds: data.alertIds,
          now: now,
        });

      moves = plan.moves;
      alone = plan.alone;

      if (moves.length > 0) {
        await this.writeMoves({
          projectId: data.projectId,
          target: data.target,
          rootCause: data.rootCause,
          moves: moves,
          now: now,
        });
      }
    } catch (error) {
      logger.error(
        `Could not move ${data.alertIds.length} alerts together into alert state ${data.target.id.toString()}: ${error}`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );

      return { moved: [], movedAlone: [], failed: data.alertIds };
    } finally {
      // Before any alert is moved on its own: that move takes the same lock.
      await this.giveBackLocks(data.projectId, locks);
    }

    const aloneResult: { moved: Array<ObjectID>; failed: Array<ObjectID> } =
      await this.moveEachAlone({
        projectId: data.projectId,
        target: data.target,
        rootCause: data.rootCause,
        alertIds: alone,
      });

    if (moves.length === 0) {
      return {
        moved: [],
        movedAlone: aloneResult.moved,
        failed: aloneResult.failed,
      };
    }

    const moved: Array<MovedAlert> = await this.recordInFeeds({
      projectId: data.projectId,
      target: data.target,
      rootCause: data.rootCause,
      moves: moves,
      now: now,
    });

    // Never throws.
    await OnCallAcknowledgementTimeout.onRecordsStateChanged({
      kind: "alert",
      projectId: data.projectId,
      stateId: data.target.id,
      records: moves.map(
        (
          move: PlannedMove,
        ): { recordId: ObjectID; previousStateId: ObjectID } => {
          return {
            recordId: move.alertId,
            previousStateId: move.previousStateId,
          };
        },
      ),
    });

    return {
      moved: moved,
      movedAlone: aloneResult.moved,
      failed: aloneResult.failed,
    };
  }

  /*
   * Each alert's lock, one after another in the order of their ids: two
   * moves of overlapping alerts take the ones they share in the same order,
   * so neither waits for a lock the other holds while holding one it wants.
   * A lock that cannot be had is null, and the move goes ahead without it,
   * as one alert's does.
   */
  private static async takeLocks(
    projectId: ObjectID,
    alertIds: Array<ObjectID>,
  ): Promise<Array<TakenLock>> {
    const inOrder: Array<ObjectID> = [...alertIds].sort(
      (a: ObjectID, b: ObjectID): number => {
        return this.keyOf(a).localeCompare(this.keyOf(b));
      },
    );

    const locks: Array<TakenLock> = [];

    for (const alertId of inOrder) {
      locks.push({
        alertId: alertId,
        lock: await StateChangeLock.take({
          namespace: ALERT_STATE_CHANGE_LOCK,
          eventId: alertId,
          logAttributes: this.logAttributesOf(projectId, alertId),
        }),
      });
    }

    return locks;
  }

  // Never throws.
  private static async giveBackLocks(
    projectId: ObjectID,
    locks: Array<TakenLock>,
  ): Promise<void> {
    await Promise.all(
      locks.map((taken: TakenLock): Promise<void> => {
        return StateChangeLock.giveBack(
          taken.lock,
          this.logAttributesOf(projectId, taken.alertId),
        );
      }),
    );
  }

  /*
   * Which alerts of the chunk move together, from which row, and which move
   * on their own: one read of their open timeline rows, and one round trip
   * to Valkey for the lines of state changes waiting to be posted.
   */
  private static async planMoves(data: {
    projectId: ObjectID;
    target: TargetState;
    alertIds: Array<ObjectID>;
    now: Date;
  }): Promise<{ moves: Array<PlannedMove>; alone: Array<ObjectID> }> {
    const [rows, withWaiting] = await Promise.all([
      AlertStateTimelineService.findBy({
        query: {
          projectId: data.projectId,
          alertId: QueryHelper.any(data.alertIds),
          endsAt: QueryHelper.isNull(),
        },
        select: {
          _id: true,
          alertId: true,
          alertStateId: true,
          startsAt: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      }),
      /*
       * A change of an alert with changes waiting joins their line, to be
       * posted after them (RecordStateChangeFollowUp): moved on its own.
       */
      RecordStateChangeFollowUp.findRecordsWithWaiting(
        CreatedRecordType.Alert,
        data.alertIds,
      ),
    ]);

    const openRows: Map<string, Array<AlertStateTimeline>> = new Map<
      string,
      Array<AlertStateTimeline>
    >();

    for (const row of rows) {
      if (!row.alertId) {
        continue;
      }

      const key: string = this.keyOf(row.alertId);
      openRows.set(key, [...(openRows.get(key) || []), row]);
    }

    const listed: Set<string> = new Set<string>(
      data.target.states.map((state: AlertState): string => {
        return state.id ? this.keyOf(state.id) : "";
      }),
    );

    const moves: Array<PlannedMove> = [];
    const alone: Array<ObjectID> = [];

    for (const alertId of data.alertIds) {
      const key: string = this.keyOf(alertId);
      const open: Array<AlertStateTimeline> = openRows.get(key) || [];
      const row: AlertStateTimeline | undefined = open[0];

      if (
        open.length !== 1 ||
        !row?.id ||
        !row.alertStateId ||
        !row.startsAt ||
        OneUptimeDate.isAfter(row.startsAt, data.now) ||
        !listed.has(this.keyOf(row.alertStateId)) ||
        withWaiting.has(key)
      ) {
        alone.push(alertId);
        continue;
      }

      if (
        !StateMoveUtil.isMoveAllowed({
          list: StateMoveUtil.getList(StateMoveRecord.Alert),
          states: data.target.states,
          fromStateId: row.alertStateId,
          toStateId: data.target.id,
        })
      ) {
        // In that state already, or past it: left where it is.
        continue;
      }

      moves.push({
        alertId: alertId,
        previousRowId: row.id,
        previousStateId: row.alertStateId,
      });
    }

    return { moves: moves, alone: alone };
  }

  // The chunk's moves, written in the order one alert's move writes them.
  private static async writeMoves(data: {
    projectId: ObjectID;
    target: TargetState;
    rootCause: string;
    moves: Array<PlannedMove>;
    now: Date;
  }): Promise<void> {
    const rows: Array<AlertStateTimeline> = data.moves.map(
      (move: PlannedMove): AlertStateTimeline => {
        const row: AlertStateTimeline = new AlertStateTimeline();
        row.projectId = data.projectId;
        row.alertId = move.alertId;
        row.alertStateId = data.target.id;
        row.startsAt = data.now;
        // Nobody is told of OneUptime's own move.
        row.isOwnerNotified = true;
        row.rootCause = data.rootCause;
        return row;
      },
    );

    // The new rows, with their workflows' On Create.
    await AlertStateTimelineService.createRowsOfStatesChange(rows);

    /*
     * The rows before them end where they start. What the update's hook
     * would do for each alert - work its metrics out again - followUp does.
     */
    await AlertStateTimelineService.updateBy({
      query: {
        _id: QueryHelper.any(
          data.moves.map((move: PlannedMove): ObjectID => {
            return move.previousRowId;
          }),
        ),
        projectId: data.projectId,
        endsAt: QueryHelper.isNull(),
      },
      data: {
        endsAt: data.now,
      },
      skip: 0,
      limit: data.moves.length,
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });

    // Their current state, as OneUptime's own write (StateChangeFollowOn).
    await AlertService.updateBy({
      query: {
        _id: QueryHelper.any(
          data.moves.map((move: PlannedMove): ObjectID => {
            return move.alertId;
          }),
        ),
        projectId: data.projectId,
      },
      data: {
        currentAlertStateId: data.target.id,
      },
      skip: 0,
      limit: data.moves.length,
      props: {
        isRoot: true,
      },
    });
  }

  // Each alert moved on its own, as it always was. One that fails is logged.
  private static async moveEachAlone(data: {
    projectId: ObjectID;
    target: TargetState;
    rootCause: string;
    alertIds: Array<ObjectID>;
  }): Promise<{ moved: Array<ObjectID>; failed: Array<ObjectID> }> {
    const moved: Array<ObjectID> = [];
    const failed: Array<ObjectID> = [];

    for (const alertId of data.alertIds) {
      try {
        await AlertService.changeAlertState({
          projectId: data.projectId,
          alertId: alertId,
          alertStateId: data.target.id,
          notifyOwners: false,
          rootCause: data.rootCause,
          stateChangeLog: undefined,
          props: { isRoot: true },
        });
        moved.push(alertId);
      } catch (error) {
        failed.push(alertId);
        logger.error(
          `Could not move alert ${alertId.toString()} into alert state ${data.target.id.toString()}: ${error}`,
          this.logAttributesOf(data.projectId, alertId),
        );
      }
    }

    return { moved: moved, failed: failed };
  }

  // Each moved alert's feed entry, worded as its own move words it, in one INSERT.
  private static async recordInFeeds(data: {
    projectId: ObjectID;
    target: TargetState;
    rootCause: string;
    moves: Array<PlannedMove>;
    now: Date;
  }): Promise<Array<MovedAlert>> {
    const alerts: Array<Alert> = await AlertService.findBy({
      query: {
        _id: QueryHelper.any(
          data.moves.map((move: PlannedMove): ObjectID => {
            return move.alertId;
          }),
        ),
        projectId: data.projectId,
      },
      select: {
        _id: true,
        alertNumber: true,
        alertNumberWithPrefix: true,
        postUpdatesToWorkspaceChannels: true,
      },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      props: { isRoot: true },
    });

    const alertsById: Map<string, Alert> = new Map<string, Alert>();

    for (const alert of alerts) {
      if (alert.id) {
        alertsById.set(this.keyOf(alert.id), alert);
      }
    }

    const moved: Array<MovedAlert> = [];
    const items: Array<AlertStateChangeFeedItem> = [];

    for (const move of data.moves) {
      const alert: Alert | undefined = alertsById.get(this.keyOf(move.alertId));

      const numberDisplay: string =
        AlertStateTimelineService.getAlertNumberDisplay({
          number: alert?.alertNumber ? Number(alert.alertNumber) : null,
          numberWithPrefix: alert?.alertNumberWithPrefix || null,
        });
      const link: string = (
        await AlertService.getAlertLinkInDashboard(data.projectId, move.alertId)
      ).toString();

      moved.push({
        alertId: move.alertId,
        previousStateId: move.previousStateId,
        numberDisplay: numberDisplay,
        link: link,
        hasOwnChannels:
          (alert?.postUpdatesToWorkspaceChannels || []).length > 0,
      });

      items.push({
        alertId: move.alertId,
        projectId: data.projectId,
        displayColor: data.target.color,
        postedAt: data.now,
        ...AlertStateTimelineService.getStateChangeFeedText({
          stateEmoji: data.target.emoji,
          alertNumberDisplay: numberDisplay,
          alertLink: link,
          stateName: data.target.name,
          rootCause: data.rootCause,
        }),
      });
    }

    // Never throws.
    await AlertFeedService.createStateChangeFeedItems(items);

    return moved;
  }

  /*
   * What follows the move of each alert moved together with others, each
   * part for the alerts it concerns: one that fails is logged, and the
   * others go on.
   */
  private static async followUp(data: {
    projectId: ObjectID;
    target: TargetState;
    moved: Array<MovedAlert>;
    rootCause: string;
  }): Promise<void> {
    const alertIds: Array<ObjectID> = data.moved.map(
      (alert: MovedAlert): ObjectID => {
        return alert.alertId;
      },
    );

    /*
     * Roll up acknowledgement to any open alert episodes containing these
     * alerts (#13511). Skipped when the alerts moved because their episode
     * cascaded down (STATE_CHANGED_BY_EPISODE).
     */
    if (
      data.target.isAcknowledged &&
      data.rootCause !== STATE_CHANGED_BY_EPISODE
    ) {
      await this.quietly(data.projectId, null, async (): Promise<void> => {
        await EpisodeAutoAcknowledge.acknowledgeAlertEpisodesIfAllAlertsAcknowledged(
          {
            projectId: data.projectId,
            alertIds: alertIds,
          },
        );
      });
    }

    // First, so a channel hears of the move as soon as it can. Never throws.
    await this.tellOwnChannels({
      projectId: data.projectId,
      target: data.target,
      alerts: data.moved,
    });

    /*
     * Its metrics and measurements: a new row moves every anchor that
     * resolves against it, so they are worked out again, as the update of
     * the row before it would have had them worked out.
     */
    await ArrayUtil.forEachWithConcurrency(
      alertIds,
      FOLLOW_UP_CONCURRENCY,
      async (alertId: ObjectID): Promise<void> => {
        await this.quietly(data.projectId, alertId, () => {
          return AlertService.refreshAlertMetrics({ alertId: alertId });
        });
        await this.quietly(data.projectId, alertId, () => {
          return AlertMeasurementValueService.recomputeForAlert({
            alertId: alertId,
          });
        });
      },
    );

    await this.quietly(data.projectId, null, () => {
      return this.refreshCards({
        projectId: data.projectId,
        target: data.target,
        alertIds: alertIds,
      });
    });

    /*
     * And what their channels' topics say, a few at a time, once each has
     * settled (WorkspaceChannelTopic, #13788).
     */
    for (const alertId of alertIds) {
      WorkspaceChannelTopic.refreshInBackground({
        recordType: WorkspaceLiveMessageAnnouncementRecordType.Alert,
        recordId: alertId,
      });
    }

    await this.quietly(data.projectId, null, () => {
      return this.tellFormFollowers({
        projectId: data.projectId,
        target: data.target,
        alertIds: alertIds,
      });
    });

    if (data.target.isResolved) {
      await this.quietly(data.projectId, null, () => {
        return this.gradeInvestigations({
          projectId: data.projectId,
          target: data.target,
          alerts: data.moved,
        });
      });
    }
  }

  // The card each alert's Slack or Microsoft Teams message shows, for those that have one.
  private static async refreshCards(data: {
    projectId: ObjectID;
    target: TargetState;
    alertIds: Array<ObjectID>;
  }): Promise<void> {
    const alertIdOfKey: Map<string, ObjectID> = new Map<string, ObjectID>();

    for (const alertId of data.alertIds) {
      alertIdOfKey.set(
        WorkspaceRecordAnnouncementCard.getLiveMessageKey(
          WorkspaceLiveMessageAnnouncementRecordType.Alert,
          alertId,
        ),
        alertId,
      );
    }

    const kept: Array<WorkspaceLiveMessage> =
      await WorkspaceLiveMessageService.findBy({
        query: {
          projectId: data.projectId,
          messageKey: QueryHelper.any(Array.from(alertIdOfKey.keys())),
        },
        select: {
          messageKey: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      });

    const withCards: Map<string, ObjectID> = new Map<string, ObjectID>();

    for (const message of kept) {
      const alertId: ObjectID | undefined = alertIdOfKey.get(
        message.messageKey || "",
      );

      if (alertId) {
        withCards.set(this.keyOf(alertId), alertId);
      }
    }

    await ArrayUtil.forEachWithConcurrency(
      Array.from(withCards.values()),
      FOLLOW_UP_CONCURRENCY,
      async (alertId: ObjectID): Promise<void> => {
        await this.quietly(data.projectId, alertId, () => {
          return WorkspaceRecordAnnouncementCard.refresh({
            projectId: data.projectId,
            recordType: WorkspaceLiveMessageAnnouncementRecordType.Alert,
            recordId: alertId,
            stateName: data.target.name,
            stateEmoji: data.target.emoji,
            isAcknowledged: data.target.isAcknowledged,
            isResolved: data.target.isResolved,
          });
        });
      },
    );
  }

  // The people following the form request an alert was created by (FormFollowUp).
  private static async tellFormFollowers(data: {
    projectId: ObjectID;
    target: TargetState;
    alertIds: Array<ObjectID>;
  }): Promise<void> {
    const submissions: Array<FormSubmission> =
      await FormSubmissionService.findBy({
        query: {
          projectId: data.projectId,
          alertId: QueryHelper.any(data.alertIds),
        },
        select: {
          alertId: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      });

    const told: Set<string> = new Set<string>();

    for (const submission of submissions) {
      const alertId: ObjectID | undefined = submission.alertId;

      if (!alertId || told.has(this.keyOf(alertId))) {
        continue;
      }

      told.add(this.keyOf(alertId));

      FormFollowUp.tellOfStateChangeInBackground({
        recordType: FormTargetType.Alert,
        recordId: alertId,
        projectId: data.projectId,
        stateId: data.target.id,
      });
    }
  }

  /*
   * OneUptime AI's investigation of each alert the move resolves - one that
   * was not resolved before it - graded against the root cause people
   * wrote (InvestigationGrader), for those it investigated.
   */
  private static async gradeInvestigations(data: {
    projectId: ObjectID;
    target: TargetState;
    alerts: Array<MovedAlert>;
  }): Promise<void> {
    const resolvedNow: Array<ObjectID> = data.alerts
      .filter((alert: MovedAlert): boolean => {
        return !ResolvedStateUtil.isResolved({
          list: StateListType.AlertState,
          states: data.target.states,
          stateId: alert.previousStateId,
        });
      })
      .map((alert: MovedAlert): ObjectID => {
        return alert.alertId;
      });

    if (resolvedNow.length === 0) {
      return;
    }

    const runs: Array<AIRun> = await AIRunService.findBy({
      query: {
        projectId: data.projectId,
        runType: AIRunType.Investigation,
        status: AIRunStatus.Completed,
        triggeredByAlertId: QueryHelper.any(resolvedNow),
      },
      select: {
        triggeredByAlertId: true,
      },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      props: { isRoot: true },
    });

    const investigated: Map<string, ObjectID> = new Map<string, ObjectID>();

    for (const run of runs) {
      if (run.triggeredByAlertId) {
        investigated.set(
          this.keyOf(run.triggeredByAlertId),
          run.triggeredByAlertId,
        );
      }
    }

    // Never throws.
    await ArrayUtil.forEachWithConcurrency(
      Array.from(investigated.values()),
      FOLLOW_UP_CONCURRENCY,
      async (alertId: ObjectID): Promise<void> => {
        await InvestigationGrader.gradeInvestigationOnResolve({
          alertId: alertId,
          projectId: data.projectId,
          writtenRootCause: undefined,
        });
      },
    );
  }

  /*
   * AN ALERT'S OWN CHANNELS HEAR OF ITS MOVE (#12682).
   *
   * Each alert with channels of its own - those a rule with "Create a
   * channel for each alert" opened for it - is told there of its move as
   * its own move tells them: its state change, posted to those channels
   * only (onlyRecordChannels), to each whose rule wants a state change; and
   * at the project's last state the message they get before they are
   * archived, then their archive. One alert's channel hears of that alert
   * alone, so however many alerts move, no channel hears of more than one
   * of them here.
   *
   * The existing channels and chats the alerts' rules name are not told:
   * one that hears of every alert would hear a message for each. It hears
   * of the move from the episode or incident that made it, whose own post
   * says how many of its alerts moved with it - once.
   *
   * An alert that has moved on since - a monitor resolving it a moment
   * later - is not told: its later change tells its channels, and this one
   * is not posted after it. Never throws: an alert that cannot be told is
   * logged, and the others are still told.
   */
  private static async tellOwnChannels(data: {
    projectId: ObjectID;
    target: TargetState;
    alerts: Array<MovedAlert>;
  }): Promise<void> {
    await ArrayUtil.forEachWithConcurrency(
      data.alerts.filter((alert: MovedAlert): boolean => {
        return alert.hasOwnChannels;
      }),
      FOLLOW_UP_CONCURRENCY,
      async (alert: MovedAlert): Promise<void> => {
        if (
          !(await this.isStillIn({
            projectId: data.projectId,
            alertId: alert.alertId,
            stateId: data.target.id,
          }))
        ) {
          return;
        }

        await this.quietly(data.projectId, alert.alertId, () => {
          return WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification(
            this.getOwnChannelsMessage({
              projectId: data.projectId,
              target: data.target,
              alert: alert,
            }),
          );
        });

        // Archived once the move was posted in them, as its own move archives them.
        if (data.target.isLast) {
          await this.quietly(data.projectId, alert.alertId, () => {
            return WorkspaceNotificationRuleService.archiveWorkspaceChannels({
              projectId: data.projectId,
              notificationFor: {
                alertId: alert.alertId,
              },
              sendMessageBeforeArchiving: {
                _type: "WorkspacePayloadMarkdown",
                text: AlertStateTimelineService.getArchiveMessage({
                  alertNumberDisplay: alert.numberDisplay,
                  alertLink: alert.link,
                }),
              },
            });
          });
        }
      },
    );
  }

  /*
   * An alert's move, as its own channels are told of it: the line its own
   * move posts, as OneUptime - nobody leads it - and the update it is for
   * the rules that choose their updates (resolving it, or any other state
   * change).
   */
  private static getOwnChannelsMessage(data: {
    projectId: ObjectID;
    target: TargetState;
    alert: AlertMovedTogether;
  }): WorkspaceMarkdownNotification {
    const message: WorkspaceMarkdownNotification = this.getMoveMessage(data);

    return {
      ...message,
      workspaceNotification: {
        ...message.workspaceNotification,
        onlyRecordChannels: true,
      },
    };
  }

  /*
   * An alert's move, as its own move posts it: the line, and the update it
   * is for the rules that choose their updates.
   */
  private static getMoveMessage(data: {
    projectId: ObjectID;
    target: TargetState;
    alert: AlertMovedTogether;
  }): WorkspaceMarkdownNotification {
    return {
      projectId: data.projectId,
      notificationFor: {
        alertId: data.alert.alertId,
      },
      feedInfoInMarkdown: AlertStateTimelineService.getStateChangeFeedText({
        stateEmoji: data.target.emoji,
        alertNumberDisplay: data.alert.numberDisplay,
        alertLink: data.alert.link,
        stateName: data.target.name,
        rootCause: undefined,
      }).feedInfoInMarkdown,
      workspaceNotification: {
        sendWorkspaceNotification: true,
        updateKinds: [
          NotificationRuleUpdates.getStateChangeKind({
            isResolved: data.target.isResolved,
            wasResolved: ResolvedStateUtil.isResolved({
              list: StateListType.AlertState,
              states: data.target.states,
              stateId: data.alert.previousStateId,
            }),
          }),
        ],
      },
    };
  }

  /*
   * Whether the alert is in the state it was moved into still. False - and
   * logged - when it cannot be read: its channels are not told then.
   */
  private static async isStillIn(data: {
    projectId: ObjectID;
    alertId: ObjectID;
    stateId: ObjectID;
  }): Promise<boolean> {
    try {
      const alert: Alert | null = await AlertService.findOneBy({
        query: {
          _id: data.alertId,
          projectId: data.projectId,
        },
        select: {
          currentAlertStateId: true,
        },
        props: { isRoot: true },
      });

      return Boolean(
        alert?.currentAlertStateId &&
          this.keyOf(alert.currentAlertStateId) === this.keyOf(data.stateId),
      );
    } catch (error) {
      logger.error(
        `Could not read whether alert ${data.alertId.toString()} is still in the state it was moved into, so its own channels are not told of the move: ${error}`,
        this.logAttributesOf(data.projectId, data.alertId),
      );
      return false;
    }
  }

  // Runs a follow-up: one that fails is logged, and never thrown.
  private static async quietly(
    projectId: ObjectID,
    alertId: ObjectID | null,
    followUp: () => Promise<unknown>,
  ): Promise<void> {
    try {
      await followUp();
    } catch (error) {
      logger.error(
        `Could not finish what follows the move of ${alertId ? `alert ${alertId.toString()}` : "alerts moved together"} into a new state: ${error}`,
        alertId
          ? this.logAttributesOf(projectId, alertId)
          : ({ projectId: projectId.toString() } as LogAttributes),
      );
    }
  }

  private static keyOf(id: ObjectID): string {
    return id.toString().toLowerCase();
  }

  private static logAttributesOf(
    projectId: ObjectID,
    alertId: ObjectID,
  ): LogAttributes {
    return {
      projectId: projectId.toString(),
      alertId: alertId.toString(),
    } as LogAttributes;
  }
}
