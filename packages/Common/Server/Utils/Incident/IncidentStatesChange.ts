import Incident from "../../../Models/DatabaseModels/Incident";
import AIRun from "../../../Models/DatabaseModels/AIRun";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "../../../Models/DatabaseModels/IncidentStateTimeline";
import FormSubmission from "../../../Models/DatabaseModels/FormSubmission";
import IncidentAlert from "../../../Models/DatabaseModels/IncidentAlert";
import IncidentSla from "../../../Models/DatabaseModels/IncidentSla";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import WorkspaceLiveMessage from "../../../Models/DatabaseModels/WorkspaceLiveMessage";
import AIRunStatus from "../../../Types/AI/AIRunStatus";
import AIRunType from "../../../Types/AI/AIRunType";
import Color from "../../../Types/Color";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import OneUptimeDate from "../../../Types/Date";
import BadDataException from "../../../Types/Exception/BadDataException";
import FormTargetType from "../../../Types/Form/FormTargetType";
import ObjectID from "../../../Types/ObjectID";
import StateChangeSubscriberNotification from "../../../Types/StatusPage/StateChangeSubscriberNotification";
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
import IncidentAlertService, {
  LinkedAlertsMoved,
} from "../../Services/IncidentAlertService";
import IncidentFeedService, {
  IncidentStateChangeFeedItem,
} from "../../Services/IncidentFeedService";
import IncidentMeasurementValueService from "../../Services/IncidentMeasurementValueService";
import IncidentService from "../../Services/IncidentService";
import IncidentSlaService from "../../Services/IncidentSlaService";
import IncidentStateService from "../../Services/IncidentStateService";
import IncidentStateTimelineService, {
  INCIDENT_STATE_CHANGE_SUBSCRIBERS_SKIPPED_MESSAGE,
} from "../../Services/IncidentStateTimelineService";
import FormSubmissionService from "../../Services/FormSubmissionService";
import WorkspaceLiveMessageService from "../../Services/WorkspaceLiveMessageService";
import WorkspaceNotificationRuleService, {
  NotificationFor,
  WorkspaceMarkdownNotification,
  WorkspaceMarkdownNotificationOfMany,
} from "../../Services/WorkspaceNotificationRuleService";
import QueryHelper from "../../Types/Database/QueryHelper";
import EpisodeAutoAcknowledge from "../Episode/EpisodeAutoAcknowledge";
import AIIncidentPostmortemRunner from "../AI/SRE/IncidentPostmortemRunner";
import AlertStatesChange, {
  AlertMovedTogether,
  AlertsMovedWith,
} from "../Alert/AlertStatesChange";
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
 * INCIDENTS MOVED INTO ONE STATE TOGETHER, BY ONEUPTIME (issue #12683).
 *
 * An incident episode's state change is carried over to the incidents in
 * it. Each incident was moved on its own, as a person's change moves one:
 * a row of its state timeline, some twenty statements, a Valkey lock and a
 * post to Slack and Microsoft Teams each - in the request or job that
 * changed the episode, holding the episode's own lock the while. Resolving
 * an episode of 500 incidents ran some 10,000 statements there, and posted
 * 500 times to a channel that hears of every incident. The alerts of an
 * alert episode are moved this way since #12329 (AlertStatesChange); here
 * incidents are, with what an incident's move does that an alert's does
 * not.
 *
 * They are moved CHUNK_SIZE at a time. For each chunk:
 *
 *   - each incident's own lock (StateChangeLock), the one every change of
 *     its state takes, taken in the order of the incidents' ids, so two
 *     moves of overlapping incidents never wait for each other: a change
 *     made at the same moment - a monitor resolving one of them - comes
 *     before or after, never between;
 *   - one read of their open timeline rows. Each incident is held to the
 *     rule its own timeline holds it to (Common/Utils/StateMove): one in
 *     that state already, or past it, is left where it is;
 *   - one INSERT of their new rows - each starting now, as OneUptime, with
 *     the cause given, nobody notified, and the status page subscribers not
 *     notified (StateChangeSubscriberNotification), with each row's On
 *     Create workflow event - one UPDATE ending the rows before them where
 *     the new ones start, and one UPDATE of the incidents' current state,
 *     whose hooks run as for one incident's (the audit log, workflows, open
 *     dashboards and status pages, the open incidents the monitors know of:
 *     MonitorOpenRecords);
 *   - one INSERT of their feed entries, worded as an incident's own change
 *     words it, and posted to no channel the incidents share: their episode
 *     says how many moved, once, where it is posted, and once it has moved
 *     them all, a channel their rules name that does not hear it is told of
 *     them in one message (tellSharedChannels, #12717);
 *   - the on-call policies that page again after an acknowledgement
 *     (OnCallAcknowledgementTimeout): their clocks started or stopped, with
 *     one read of their runs.
 *
 * What else follows an incident's move runs afterwards (followUp),
 * FOLLOW_UP_CONCURRENCY incidents at a time, and only for the incidents it
 * concerns - which those are is read once for them all: the incidents with
 * monitors to give back, with linked alerts, with an SLA open, with their
 * own channels, cards or form requests, and whether the project drafts
 * postmortems - each as its own move does it (IncidentStateTimelineService
 * .onCreateSuccess):
 *
 *   - its own channels - those OneUptime created for it - told of its move,
 *     and at its last state archived;
 *   - the monitors it holds given back when the move resolves it: their
 *     monitoring resumes, their status returns to operational
 *     (IncidentService.markMonitorsActiveForMonitoring), and it holds them
 *     no more (holdsMonitors);
 *   - the alerts linked to it moved with it, as the project's linked alert
 *     switches say (IncidentAlertService.cascadeIncidentStateToLinkedAlerts),
 *     the entry counting them filed in its feed, and posted to no channel:
 *     the incident's own move is not posted to its shared channels either.
 *     The channels the alerts' rules name are told once of every incident's
 *     alerts, once they have all moved (linkedAlertsMoved,
 *     tellLinkedAlertsSharedChannels, #12738);
 *   - its SLA: responded, resolved, or a new one for a reopen
 *     (IncidentStateTimelineService.trackSlaStateChange);
 *   - when the move resolves it, OneUptime AI's postmortem draft and the
 *     grading of its investigation;
 *   - its metrics and measurements worked out again; the card its Slack or
 *     Microsoft Teams message shows; the people following the form request
 *     it came from.
 *
 * Nothing a person does follows: OneUptime moves them, so no Incident
 * Commander is assigned, and no milestone is reached - as it always was,
 * since the episode's change moved its incidents as OneUptime.
 *
 * An incident whose timeline is not as a move expects - no open row, more
 * than one, one dated after now, a state the project's list does not hold
 * yet - or that has state changes waiting to be posted in its line
 * (RecordStateChangeFollowUp), is moved on its own, as it always was.
 */

// How many incidents one set of statements moves.
const CHUNK_SIZE: number = 500;

// How many incidents' follow-ups run at once.
const FOLLOW_UP_CONCURRENCY: number = 5;

// The lock every change of an incident's state takes (IncidentStateTimelineService.onBeforeCreate).
const INCIDENT_STATE_CHANGE_LOCK: string = "IncidentStateTimeline.create";

// An incident moved together with others, as what is said of its move names it.
export interface IncidentMovedTogether {
  incidentId: ObjectID;
  // The state it moved from: whether the move resolved it.
  previousStateId: ObjectID;
  // "INC-5", "#5".
  numberDisplay: string;
  // Its page in the Dashboard.
  link: string;
}

/*
 * The episode whose state change moved incidents, as the channels that hear
 * of the incidents but not of it are told (tellSharedChannels, #12717).
 */
export interface IncidentsMovedWith {
  notificationFor: NotificationFor;
  // How the message names it: "Episode #12".
  displayName: string;
  // Its page in the Dashboard.
  link: string;
  /*
   * How its own post of the change - which counts the incidents it moved -
   * is posted: a channel or chat it goes to is not told of the incidents
   * again. Null when it is not posted (its first state): none is left out
   * then.
   */
  postedAs: { updateKinds: Array<NotificationRuleUpdateKind> } | null;
}

export interface IncidentStatesChangeResult {
  // The incidents moved together, in the order given.
  movedIncidentIds: Array<ObjectID>;
  // The same incidents, as what is said of their move names them.
  movedIncidents: Array<IncidentMovedTogether>;
  // The incidents moved on their own, in the order given.
  movedAloneIncidentIds: Array<ObjectID>;
  // The incidents that could not be moved: each logged.
  failedIncidentIds: Array<ObjectID>;
  /*
   * What follows the moves - metrics, cards, follow-ups, archives - running
   * on its own: done when it settles, and never failing.
   */
  followUp: Promise<void>;
  /*
   * The alerts linked to the incidents moved together, as their moves took
   * them, into each state: once they have all moved, as part of followUp.
   * Never failing - none when they could not be moved (#12738).
   */
  linkedAlertsMoved: Promise<Array<LinkedAlertsMoved>>;
}

// What the moves need of the state the incidents move into.
interface TargetState {
  id: ObjectID;
  name: string;
  color: Color | undefined;
  emoji: string;
  isResolved: boolean;
  isAcknowledged: boolean;
  // The project's last state, which archives an incident's own channels.
  isLast: boolean;
  // The project's states, top first: the rule each move is held to.
  states: Array<IncidentState>;
}

// An incident a chunk moves together with the others, and the row it moves from.
interface PlannedMove {
  incidentId: ObjectID;
  previousRowId: ObjectID;
  previousStateId: ObjectID;
}

// What the follow-ups need of an incident moved together with the others.
interface MovedIncident extends IncidentMovedTogether {
  // When its new row starts: its SLA's and its monitors' time.
  movedAt: Date;
  hasOwnChannels: boolean;
}

// An incident's move, as the channels its rules name are told of it together.
interface SharedChannelsMessage extends WorkspaceMarkdownNotificationOfMany {
  incident: IncidentMovedTogether;
}

interface ChunkResult {
  moved: Array<MovedIncident>;
  movedAlone: Array<ObjectID>;
  failed: Array<ObjectID>;
}

interface TakenLock {
  incidentId: ObjectID;
  lock: SemaphoreMutex | null;
}

export default class IncidentStatesChange {
  public static readonly CHUNK_SIZE: number = CHUNK_SIZE;

  /*
   * How many incidents a message about several names (getMarkdownOfMany):
   * the rest it counts. Twenty links fit Slack's 3,000 characters a
   * section, Teams's card and a phone's screen, as an alert message's do.
   */
  public static readonly INCIDENTS_NAMED: number = 20;

  /*
   * Moves the incidents into `incidentStateId` as OneUptime, with `rootCause` as
   * the reason each timeline row and feed entry gives: no person is
   * credited, and nobody is notified. Throws only when the state is not the
   * project's; an incident, or a chunk of them, that cannot be moved is logged,
   * and the others go on.
   */
  @CaptureSpan()
  public static async change(data: {
    projectId: ObjectID;
    incidentStateId: ObjectID;
    incidentIds: Array<ObjectID>;
    rootCause: string;
  }): Promise<IncidentStatesChangeResult> {
    const result: IncidentStatesChangeResult = {
      movedIncidentIds: [],
      movedIncidents: [],
      movedAloneIncidentIds: [],
      failedIncidentIds: [],
      followUp: Promise.resolve(),
      linkedAlertsMoved: Promise.resolve([]),
    };

    const incidentIds: Array<ObjectID> = this.withoutRepeats(data.incidentIds);

    if (incidentIds.length === 0) {
      return result;
    }

    const target: TargetState = await this.readTargetState({
      projectId: data.projectId,
      incidentStateId: data.incidentStateId,
    });

    const moved: Array<MovedIncident> = [];

    for (
      let index: number = 0;
      index < incidentIds.length;
      index += CHUNK_SIZE
    ) {
      const chunk: ChunkResult = await this.changeChunk({
        projectId: data.projectId,
        target: target,
        rootCause: data.rootCause,
        incidentIds: incidentIds.slice(index, index + CHUNK_SIZE),
      });

      moved.push(...chunk.moved);
      result.movedAloneIncidentIds.push(...chunk.movedAlone);
      result.failedIncidentIds.push(...chunk.failed);
    }

    result.movedIncidentIds = moved.map((incident: MovedIncident): ObjectID => {
      return incident.incidentId;
    });

    result.movedIncidents = moved.map(
      (incident: MovedIncident): IncidentMovedTogether => {
        return {
          incidentId: incident.incidentId,
          previousStateId: incident.previousStateId,
          numberDisplay: incident.numberDisplay,
          link: incident.link,
        };
      },
    );

    if (moved.length > 0) {
      // Settled once the linked alerts have moved, or the follow-up is over.
      let alertsMoved: (
        linked: Array<LinkedAlertsMoved>,
      ) => void = (): void => {
        // set below
      };

      result.linkedAlertsMoved = new Promise<Array<LinkedAlertsMoved>>(
        (resolve: (linked: Array<LinkedAlertsMoved>) => void) => {
          alertsMoved = resolve;
        },
      );

      result.followUp = this.followUp({
        projectId: data.projectId,
        target: target,
        moved: moved,
        rootCause: data.rootCause,
        linkedAlertsMoved: alertsMoved,
      })
        .catch((error: unknown) => {
          logger.error(
            `Could not finish what follows ${moved.length} incidents moved together into a new state: ${error}`,
            { projectId: data.projectId.toString() } as LogAttributes,
          );
        })
        .finally(() => {
          // A follow-up that stopped before its linked alerts moved none.
          alertsMoved([]);
        });
    }

    return result;
  }

  /*
   * THE CHANNELS THAT HEAR OF THE INCIDENTS, BUT NOT OF THE EPISODE THAT
   * MOVED THEM (#12717).
   *
   * An episode's own post counts the incidents its change moved, and each
   * incident's own channel hears of its own move (tellOwnChannels). A
   * channel your incident rules name - #incidents - heard neither when no
   * episode rule names it too: it heard the incidents declared, and never
   * that they were resolved. Here each such channel and chat is told once
   * of the incidents it would have heard of
   * (WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotificationsTogether):
   * of one incident, by that incident's own line; of several, in one
   * message that names the first INCIDENTS_NAMED and counts the rest.
   * Called once the change has moved every incident it moves - every page
   * of the episode's - so a channel is told once however many there are:
   *
   *   - only the channels and chats the incidents' rules name: their own
   *     channels are told apart, and no rule opens one for this;
   *   - not one that hears the episode's own post of the change
   *     (movedWith.postedAs), which counts the incidents already;
   *   - each where a rule wants the update it is - resolving them, or any
   *     other state change - as its own move would be;
   *   - of no incident whose Created message is not out yet: that message,
   *     posted later, shows it as it is by then.
   *
   * Asked first, once: whether any of the project's incident rules posts to
   * an existing channel or a chat. Without one, no incident is read for
   * this. Never throws: what cannot be told is logged.
   */
  @CaptureSpan()
  public static async tellSharedChannels(data: {
    projectId: ObjectID;
    incidentStateId: ObjectID;
    incidents: Array<IncidentMovedTogether>;
    movedWith: IncidentsMovedWith;
  }): Promise<void> {
    if (data.incidents.length === 0) {
      return;
    }

    try {
      if (
        !(await WorkspaceNotificationRuleService.hasRulesPostingToSharedChannels(
          {
            projectId: data.projectId,
            eventType: NotificationRuleEventType.Incident,
          },
        ))
      ) {
        return;
      }

      const target: TargetState = await this.readTargetState({
        projectId: data.projectId,
        incidentStateId: data.incidentStateId,
      });

      await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotificationsTogether<SharedChannelsMessage>(
        {
          projectId: data.projectId,
          notifications: data.incidents.map(
            (incident: IncidentMovedTogether): SharedChannelsMessage => {
              return {
                incident: incident,
                sayTogetherAs: this.keyOf(target.id),
                notification: this.getMoveMessage({
                  projectId: data.projectId,
                  target: target,
                  incident: incident,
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
              incidents: messages.map(
                (message: SharedChannelsMessage): IncidentMovedTogether => {
                  return message.incident;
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
        `Could not tell the channels that hear of ${data.incidents.length} incidents moved together into a new state: ${error}`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
    }
  }

  /*
   * THE CHANNELS THAT HEAR OF THE ALERTS LINKED TO THE INCIDENTS AN EPISODE
   * MOVED (#12738).
   *
   * Each incident the episode moved moves the alerts linked to it, on its
   * own (moveLinkedAlerts), and tells none of the channels the alerts'
   * rules name: told there, one message an incident would be the flood
   * again. Here, once every incident's alerts have moved, each such channel
   * is told once of all of them - one message for each state they went to:
   * resolved, or acknowledged for an alert another open incident holds -
   * naming the first of them and counting the rest, as an alert episode's
   * alerts are told (AlertStatesChange.tellSharedChannels). An alert linked
   * to two of the incidents is named once.
   *
   * No channel is left out for the episode's own post: it counts the
   * incidents, not the alerts linked to them. Without an alert rule that
   * posts to an existing channel or chat, nothing is read. Never throws.
   */
  @CaptureSpan()
  public static async tellLinkedAlertsSharedChannels(data: {
    projectId: ObjectID;
    linkedAlertsMoved: Array<LinkedAlertsMoved>;
    movedWith: AlertsMovedWith;
  }): Promise<void> {
    // The alerts each state took, every incident's, each alert once.
    const byState: Map<
      string,
      { alertStateId: ObjectID; alerts: Array<AlertMovedTogether> }
    > = new Map<
      string,
      { alertStateId: ObjectID; alerts: Array<AlertMovedTogether> }
    >();
    const named: Set<string> = new Set<string>();

    for (const entry of data.linkedAlertsMoved) {
      if (!entry.alertState._id) {
        continue;
      }

      const stateKey: string = entry.alertState._id.toString().toLowerCase();
      const forState: {
        alertStateId: ObjectID;
        alerts: Array<AlertMovedTogether>;
      } = byState.get(stateKey) || {
        alertStateId: new ObjectID(entry.alertState._id.toString()),
        alerts: [],
      };

      for (const alert of entry.together) {
        const alertKey: string = this.keyOf(alert.alertId);

        if (named.has(alertKey)) {
          continue;
        }

        named.add(alertKey);
        forState.alerts.push(alert);
      }

      if (forState.alerts.length > 0) {
        byState.set(stateKey, forState);
      }
    }

    // Never throws.
    for (const forState of byState.values()) {
      await AlertStatesChange.tellSharedChannels({
        projectId: data.projectId,
        alertStateId: forState.alertStateId,
        alerts: forState.alerts,
        movedWith: data.movedWith,
      });
    }
  }

  /*
   * The moves of several incidents one change took into one state, as a
   * channel that hears of them, and not of what moved them, reads them
   * (tellSharedChannels), in the order they were moved:
   *
   *   ✅ Changed the State of **500 Incidents** to **Resolved** with
   *   **[Episode #12](…)**:
   *   - [Incident INC-1](…)
   *   …
   *   _And 480 more._
   *
   * Incidents are named by their numbers, never their titles: a private
   * incident's title is not posted where its audience may not read.
   */
  public static getMarkdownOfMany(data: {
    stateEmoji: string;
    stateName: string;
    incidents: Array<IncidentMovedTogether>;
    movedWith: Pick<IncidentsMovedWith, "displayName" | "link">;
  }): string {
    const named: Array<IncidentMovedTogether> = data.incidents.slice(
      0,
      this.INCIDENTS_NAMED,
    );

    const links: Array<MarkdownText> = named.map(
      (incident: IncidentMovedTogether): MarkdownText => {
        return FeedMarkdown.link(
          `Incident ${incident.numberDisplay}`,
          incident.link,
        );
      },
    );

    let markdown: string =
      mdText`${data.stateEmoji} Changed the State of **${data.incidents.length} ${
        data.incidents.length === 1 ? "Incident" : "Incidents"
      }** to **${data.stateName}** with **${FeedMarkdown.link(
        data.movedWith.displayName,
        data.movedWith.link,
      )}**:\n${FeedMarkdown.bulletList(links)}`.toString();

    const notNamed: number = data.incidents.length - named.length;

    if (notNamed > 0) {
      markdown += mdText`\n\n_And ${notNamed} more._`.toString();
    }

    return markdown;
  }

  // Each incident once, where it is first named.
  private static withoutRepeats(incidentIds: Array<ObjectID>): Array<ObjectID> {
    const seen: Set<string> = new Set<string>();

    return incidentIds.filter((incidentId: ObjectID): boolean => {
      const key: string = this.keyOf(incidentId);

      if (seen.has(key)) {
        return false;
      }

      seen.add(key);
      return true;
    });
  }

  private static async readTargetState(data: {
    projectId: ObjectID;
    incidentStateId: ObjectID;
  }): Promise<TargetState> {
    const [states, state] = await Promise.all([
      // The project's list, read again should it not hold the state yet.
      IncidentStateService.getAllIncidentStatesHaving({
        projectId: data.projectId,
        stateId: data.incidentStateId,
      }),
      // Its name and colour, for the feed: the list keeps neither.
      IncidentStateService.findOneBy({
        query: {
          _id: data.incidentStateId,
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
        "The incident state to move the incidents into is not one of this project's.",
      );
    }

    const isResolved: boolean = ResolvedStateUtil.isResolved({
      list: StateListType.IncidentState,
      states: states,
      stateId: data.incidentStateId,
    });

    const isAcknowledged: boolean = AcknowledgedStateUtil.isAcknowledged({
      list: StateListType.IncidentState,
      states: states,
      stateId: data.incidentStateId,
    });

    const last: IncidentState | undefined = states[states.length - 1];

    return {
      id: data.incidentStateId,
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
        last?.id && this.keyOf(last.id) === this.keyOf(data.incidentStateId),
      ),
      states: states,
    };
  }

  private static async changeChunk(data: {
    projectId: ObjectID;
    target: TargetState;
    rootCause: string;
    incidentIds: Array<ObjectID>;
  }): Promise<ChunkResult> {
    const now: Date = OneUptimeDate.getCurrentDate();
    const locks: Array<TakenLock> = await this.takeLocks(
      data.projectId,
      data.incidentIds,
    );

    let moves: Array<PlannedMove> = [];
    let alone: Array<ObjectID> = [];

    try {
      const plan: { moves: Array<PlannedMove>; alone: Array<ObjectID> } =
        await this.planMoves({
          projectId: data.projectId,
          target: data.target,
          incidentIds: data.incidentIds,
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
        `Could not move ${data.incidentIds.length} incidents together into incident state ${data.target.id.toString()}: ${error}`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );

      return { moved: [], movedAlone: [], failed: data.incidentIds };
    } finally {
      // Before any incident is moved on its own: that move takes the same lock.
      await this.giveBackLocks(data.projectId, locks);
    }

    const aloneResult: { moved: Array<ObjectID>; failed: Array<ObjectID> } =
      await this.moveEachAlone({
        projectId: data.projectId,
        target: data.target,
        rootCause: data.rootCause,
        incidentIds: alone,
      });

    if (moves.length === 0) {
      return {
        moved: [],
        movedAlone: aloneResult.moved,
        failed: aloneResult.failed,
      };
    }

    const moved: Array<MovedIncident> = await this.recordInFeeds({
      projectId: data.projectId,
      target: data.target,
      rootCause: data.rootCause,
      moves: moves,
      now: now,
    });

    // Never throws.
    await OnCallAcknowledgementTimeout.onRecordsStateChanged({
      kind: "incident",
      projectId: data.projectId,
      stateId: data.target.id,
      records: moves.map(
        (
          move: PlannedMove,
        ): { recordId: ObjectID; previousStateId: ObjectID } => {
          return {
            recordId: move.incidentId,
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
   * Each incident's lock, one after another in the order of their ids: two
   * moves of overlapping incidents take the ones they share in the same order,
   * so neither waits for a lock the other holds while holding one it wants.
   * A lock that cannot be had is null, and the move goes ahead without it,
   * as one incident's does.
   */
  private static async takeLocks(
    projectId: ObjectID,
    incidentIds: Array<ObjectID>,
  ): Promise<Array<TakenLock>> {
    const inOrder: Array<ObjectID> = [...incidentIds].sort(
      (a: ObjectID, b: ObjectID): number => {
        return this.keyOf(a).localeCompare(this.keyOf(b));
      },
    );

    const locks: Array<TakenLock> = [];

    for (const incidentId of inOrder) {
      locks.push({
        incidentId: incidentId,
        lock: await StateChangeLock.take({
          namespace: INCIDENT_STATE_CHANGE_LOCK,
          eventId: incidentId,
          logAttributes: this.logAttributesOf(projectId, incidentId),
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
          this.logAttributesOf(projectId, taken.incidentId),
        );
      }),
    );
  }

  /*
   * Which incidents of the chunk move together, from which row, and which move
   * on their own: one read of their open timeline rows, and one round trip
   * to Valkey for the lines of state changes waiting to be posted.
   */
  private static async planMoves(data: {
    projectId: ObjectID;
    target: TargetState;
    incidentIds: Array<ObjectID>;
    now: Date;
  }): Promise<{ moves: Array<PlannedMove>; alone: Array<ObjectID> }> {
    const [rows, withWaiting] = await Promise.all([
      IncidentStateTimelineService.findBy({
        query: {
          projectId: data.projectId,
          incidentId: QueryHelper.any(data.incidentIds),
          endsAt: QueryHelper.isNull(),
        },
        select: {
          _id: true,
          incidentId: true,
          incidentStateId: true,
          startsAt: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      }),
      /*
       * A change of an incident with changes waiting joins their line, to be
       * posted after them (RecordStateChangeFollowUp): moved on its own.
       */
      RecordStateChangeFollowUp.findRecordsWithWaiting(
        CreatedRecordType.Incident,
        data.incidentIds,
      ),
    ]);

    const openRows: Map<string, Array<IncidentStateTimeline>> = new Map<
      string,
      Array<IncidentStateTimeline>
    >();

    for (const row of rows) {
      if (!row.incidentId) {
        continue;
      }

      const key: string = this.keyOf(row.incidentId);
      openRows.set(key, [...(openRows.get(key) || []), row]);
    }

    const listed: Set<string> = new Set<string>(
      data.target.states.map((state: IncidentState): string => {
        return state.id ? this.keyOf(state.id) : "";
      }),
    );

    const moves: Array<PlannedMove> = [];
    const alone: Array<ObjectID> = [];

    for (const incidentId of data.incidentIds) {
      const key: string = this.keyOf(incidentId);
      const open: Array<IncidentStateTimeline> = openRows.get(key) || [];
      const row: IncidentStateTimeline | undefined = open[0];

      if (
        open.length !== 1 ||
        !row?.id ||
        !row.incidentStateId ||
        !row.startsAt ||
        OneUptimeDate.isAfter(row.startsAt, data.now) ||
        !listed.has(this.keyOf(row.incidentStateId)) ||
        withWaiting.has(key)
      ) {
        alone.push(incidentId);
        continue;
      }

      if (
        !StateMoveUtil.isMoveAllowed({
          list: StateMoveUtil.getList(StateMoveRecord.Incident),
          states: data.target.states,
          fromStateId: row.incidentStateId,
          toStateId: data.target.id,
        })
      ) {
        // In that state already, or past it: left where it is.
        continue;
      }

      moves.push({
        incidentId: incidentId,
        previousRowId: row.id,
        previousStateId: row.incidentStateId,
      });
    }

    return { moves: moves, alone: alone };
  }

  // The chunk's moves, written in the order one incident's move writes them.
  private static async writeMoves(data: {
    projectId: ObjectID;
    target: TargetState;
    rootCause: string;
    moves: Array<PlannedMove>;
    now: Date;
  }): Promise<void> {
    const rows: Array<IncidentStateTimeline> = data.moves.map(
      (move: PlannedMove): IncidentStateTimeline => {
        const row: IncidentStateTimeline = new IncidentStateTimeline();
        row.projectId = data.projectId;
        row.incidentId = move.incidentId;
        row.incidentStateId = data.target.id;
        row.startsAt = data.now;
        // Nobody is told of OneUptime's own move.
        row.isOwnerNotified = true;
        row.rootCause = data.rootCause;

        /*
         * Nor the status page's subscribers: the row says so, as the
         * timeline's create says it of a change that notifies nobody.
         */
        row.shouldStatusPageSubscribersBeNotified = false;
        StateChangeSubscriberNotification.applyToStateChange({
          stateChange: row,
          hasPublicNote: false,
          skippedMessage: INCIDENT_STATE_CHANGE_SUBSCRIBERS_SKIPPED_MESSAGE,
        });

        return row;
      },
    );

    // The new rows, with their workflows' On Create.
    await IncidentStateTimelineService.createRowsOfStatesChange(rows);

    /*
     * The rows before them end where they start. What the update's hook
     * would do for each incident - work its metrics out again - followUp does.
     */
    await IncidentStateTimelineService.updateBy({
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
    await IncidentService.updateBy({
      query: {
        _id: QueryHelper.any(
          data.moves.map((move: PlannedMove): ObjectID => {
            return move.incidentId;
          }),
        ),
        projectId: data.projectId,
      },
      data: {
        currentIncidentStateId: data.target.id,
      },
      skip: 0,
      limit: data.moves.length,
      props: {
        isRoot: true,
      },
    });
  }

  // Each incident moved on its own, as it always was. One that fails is logged.
  private static async moveEachAlone(data: {
    projectId: ObjectID;
    target: TargetState;
    rootCause: string;
    incidentIds: Array<ObjectID>;
  }): Promise<{ moved: Array<ObjectID>; failed: Array<ObjectID> }> {
    const moved: Array<ObjectID> = [];
    const failed: Array<ObjectID> = [];

    for (const incidentId of data.incidentIds) {
      try {
        await IncidentService.changeIncidentState({
          projectId: data.projectId,
          incidentId: incidentId,
          incidentStateId: data.target.id,
          shouldNotifyStatusPageSubscribers: false,
          isSubscribersNotified: false,
          notifyOwners: false,
          rootCause: data.rootCause,
          stateChangeLog: undefined,
          props: { isRoot: true },
        });
        moved.push(incidentId);
      } catch (error) {
        failed.push(incidentId);
        logger.error(
          `Could not move incident ${incidentId.toString()} into incident state ${data.target.id.toString()}: ${error}`,
          this.logAttributesOf(data.projectId, incidentId),
        );
      }
    }

    return { moved: moved, failed: failed };
  }

  // Each moved incident's feed entry, worded as its own move words it, in one INSERT.
  private static async recordInFeeds(data: {
    projectId: ObjectID;
    target: TargetState;
    rootCause: string;
    moves: Array<PlannedMove>;
    now: Date;
  }): Promise<Array<MovedIncident>> {
    const incidents: Array<Incident> = await IncidentService.findBy({
      query: {
        _id: QueryHelper.any(
          data.moves.map((move: PlannedMove): ObjectID => {
            return move.incidentId;
          }),
        ),
        projectId: data.projectId,
      },
      select: {
        _id: true,
        incidentNumber: true,
        incidentNumberWithPrefix: true,
        postUpdatesToWorkspaceChannels: true,
      },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      props: { isRoot: true },
    });

    const incidentsById: Map<string, Incident> = new Map<string, Incident>();

    for (const incident of incidents) {
      if (incident.id) {
        incidentsById.set(this.keyOf(incident.id), incident);
      }
    }

    const moved: Array<MovedIncident> = [];
    const items: Array<IncidentStateChangeFeedItem> = [];

    for (const move of data.moves) {
      const incident: Incident | undefined = incidentsById.get(
        this.keyOf(move.incidentId),
      );

      const numberDisplay: string =
        IncidentStateTimelineService.getIncidentNumberDisplay({
          number: incident?.incidentNumber
            ? Number(incident.incidentNumber)
            : null,
          numberWithPrefix: incident?.incidentNumberWithPrefix || null,
        });
      const link: string = (
        await IncidentService.getIncidentLinkInDashboard(
          data.projectId,
          move.incidentId,
        )
      ).toString();

      moved.push({
        incidentId: move.incidentId,
        previousStateId: move.previousStateId,
        movedAt: data.now,
        numberDisplay: numberDisplay,
        link: link,
        hasOwnChannels:
          (incident?.postUpdatesToWorkspaceChannels || []).length > 0,
      });

      items.push({
        incidentId: move.incidentId,
        projectId: data.projectId,
        displayColor: data.target.color,
        postedAt: data.now,
        ...IncidentStateTimelineService.getStateChangeFeedText({
          stateEmoji: data.target.emoji,
          incidentNumberDisplay: numberDisplay,
          incidentLink: link,
          stateName: data.target.name,
          rootCause: data.rootCause,
        }),
      });
    }

    // Never throws.
    await IncidentFeedService.createStateChangeFeedItems(items);

    return moved;
  }

  /*
   * What follows the move of each incident moved together with others, each
   * part for the incidents it concerns: one that fails is logged, and the
   * others go on.
   */
  private static async followUp(data: {
    projectId: ObjectID;
    target: TargetState;
    moved: Array<MovedIncident>;
    rootCause: string;
    // Told the alerts linked to them that moved, once they all have.
    linkedAlertsMoved: (linked: Array<LinkedAlertsMoved>) => void;
  }): Promise<void> {
    const incidentIds: Array<ObjectID> = data.moved.map(
      (incident: MovedIncident): ObjectID => {
        return incident.incidentId;
      },
    );

    /*
     * Roll up acknowledgement to any open incident episodes containing these
     * incidents (#13511). Skipped when the incidents moved because their
     * episode cascaded down (STATE_CHANGED_BY_EPISODE).
     */
    if (
      data.target.isAcknowledged &&
      data.rootCause !== STATE_CHANGED_BY_EPISODE
    ) {
      await this.quietly(data.projectId, null, async (): Promise<void> => {
        await EpisodeAutoAcknowledge.acknowledgeIncidentEpisodesIfAllIncidentsAcknowledged(
          {
            projectId: data.projectId,
            incidentIds: incidentIds,
          },
        );
      });
    }

    // The incidents the move resolves: those not resolved before it.
    const resolvedNow: Array<MovedIncident> = data.target.isResolved
      ? data.moved.filter((incident: MovedIncident): boolean => {
          return !this.wasResolved(data.target, incident);
        })
      : [];

    /*
     * First the monitors the incidents it resolves hold, given back: their
     * monitoring resumes, and a monitor's next result is read as it is.
     */
    if (resolvedNow.length > 0) {
      await this.quietly(data.projectId, null, () => {
        return this.giveBackMonitors({
          projectId: data.projectId,
          incidents: resolvedNow,
        });
      });
    }

    // Then each incident's own channels, as soon as they can be. Never throws.
    await this.tellOwnChannels({
      projectId: data.projectId,
      target: data.target,
      incidents: data.moved,
    });

    /*
     * The alerts linked to each, moved with it as the project's switches
     * say, and its SLA: as its own move has them done. Which have linked
     * alerts, and which an SLA still open, is read once for them all: an
     * incident with none has nothing to carry over or to mark, and is not
     * read again for it. When either cannot be read, each incident is
     * asked, as its own move asks.
     */
    let withLinkedAlerts: Set<string> | null = null;
    let withOpenSla: Set<string> | null = null;

    // The linked alerts each incident's move took with it, into each state.
    const alertsMoved: Array<LinkedAlertsMoved> = [];

    await this.quietly(data.projectId, null, async () => {
      withLinkedAlerts = await this.findIncidentsWithLinkedAlerts({
        projectId: data.projectId,
        incidentIds: incidentIds,
      });
    });

    await this.quietly(data.projectId, null, async () => {
      withOpenSla = await this.findIncidentsWithOpenSla({
        projectId: data.projectId,
        incidentIds: incidentIds,
      });
    });

    await ArrayUtil.forEachWithConcurrency(
      data.moved,
      FOLLOW_UP_CONCURRENCY,
      async (incident: MovedIncident): Promise<void> => {
        const key: string = this.keyOf(incident.incidentId);
        const linked: Set<string> | null = withLinkedAlerts;
        const openSla: Set<string> | null = withOpenSla;

        if (!linked || linked.has(key)) {
          alertsMoved.push(
            ...(await this.moveLinkedAlerts(
              data.projectId,
              data.target,
              incident,
            )),
          );
        }

        // A reopen starts a new SLA, whether or not one is open.
        if (
          !openSla ||
          openSla.has(key) ||
          (this.wasResolved(data.target, incident) && !data.target.isResolved)
        ) {
          await this.quietly(data.projectId, incident.incidentId, () => {
            return this.trackSla(data.projectId, data.target, incident);
          });
        }
      },
    );

    // Every incident's linked alerts have moved: told once for them all (#12738).
    data.linkedAlertsMoved(alertsMoved);

    /*
     * Its metrics and measurements: a new row moves every anchor that
     * resolves against it, so they are worked out again, as the update of
     * the row before it would have had them worked out.
     */
    await ArrayUtil.forEachWithConcurrency(
      incidentIds,
      FOLLOW_UP_CONCURRENCY,
      async (incidentId: ObjectID): Promise<void> => {
        await this.quietly(data.projectId, incidentId, () => {
          return IncidentService.refreshIncidentMetrics({
            incidentId: incidentId,
          });
        });
        await this.quietly(data.projectId, incidentId, () => {
          return IncidentMeasurementValueService.recomputeForIncident({
            incidentId: incidentId,
          });
        });
      },
    );

    await this.quietly(data.projectId, null, () => {
      return this.refreshCards({
        projectId: data.projectId,
        target: data.target,
        incidentIds: incidentIds,
      });
    });

    /*
     * And what their channels' topics say, a few at a time, once each has
     * settled (WorkspaceChannelTopic, #13788).
     */
    for (const incidentId of incidentIds) {
      WorkspaceChannelTopic.refreshInBackground({
        recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
        recordId: incidentId,
      });
    }

    await this.quietly(data.projectId, null, () => {
      return this.tellFormFollowers({
        projectId: data.projectId,
        target: data.target,
        incidentIds: incidentIds,
      });
    });

    if (resolvedNow.length > 0) {
      /*
       * OneUptime AI's postmortem draft, for a project that asks for one -
       * never over a postmortem written already - each on its own: one
       * that fails is logged by the draft itself. Whether the project asks
       * for drafts is read once for them all; when it cannot be read, each
       * draft asks, as its own resolve's does.
       */
      let mayDraft: boolean = true;

      await this.quietly(data.projectId, null, async () => {
        mayDraft = await AIIncidentPostmortemRunner.mayDraftInProject(
          data.projectId,
        );
      });

      if (mayDraft) {
        await ArrayUtil.forEachWithConcurrency(
          resolvedNow,
          FOLLOW_UP_CONCURRENCY,
          async (incident: MovedIncident): Promise<void> => {
            await this.quietly(data.projectId, incident.incidentId, () => {
              return AIIncidentPostmortemRunner.draftPostmortemOnResolve({
                incidentId: incident.incidentId,
                projectId: data.projectId,
              });
            });
          },
        );
      }

      await this.quietly(data.projectId, null, () => {
        return this.gradeInvestigations({
          projectId: data.projectId,
          incidentIds: resolvedNow.map((incident: MovedIncident): ObjectID => {
            return incident.incidentId;
          }),
        });
      });
    }
  }

  /*
   * The monitors each incident the move resolves holds (Incident
   * .holdsMonitors), given back as its own resolve gives them back: their
   * monitoring resumes and their status returns to operational, from the
   * moment it was resolved, and from then on it holds nothing. An incident
   * that holds nothing - declared already resolved, or resolved once
   * already and reopened since - gives nothing back, so a status a monitor
   * holds for another reason stays; one from before this was recorded
   * gives its monitors back, as it always did. One read of the incidents;
   * each one's monitors in turn, as their own resolves would have come one
   * after another; then, in one UPDATE, that every one of them whose
   * monitors were given back - and every one that had none - holds none.
   */
  private static async giveBackMonitors(data: {
    projectId: ObjectID;
    incidents: Array<MovedIncident>;
  }): Promise<void> {
    const incidents: Array<Incident> = await IncidentService.findBy({
      query: {
        _id: QueryHelper.any(
          data.incidents.map((incident: MovedIncident): ObjectID => {
            return incident.incidentId;
          }),
        ),
        projectId: data.projectId,
      },
      select: {
        _id: true,
        monitors: {
          _id: true,
        },
        holdsMonitors: true,
      },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      props: { isRoot: true },
    });

    const movedAt: Map<string, Date> = new Map<string, Date>();

    for (const incident of data.incidents) {
      movedAt.set(this.keyOf(incident.incidentId), incident.movedAt);
    }

    // Those that hold nothing now: recorded together below.
    const givenBack: Array<ObjectID> = [];

    for (const incident of incidents) {
      if (!incident.id || incident.holdsMonitors === false) {
        continue;
      }

      const incidentId: ObjectID = incident.id;
      const monitors: Array<Monitor> = incident.monitors || [];

      if (monitors.length === 0) {
        givenBack.push(incidentId);
        continue;
      }

      try {
        await IncidentService.markMonitorsActiveForMonitoring(
          data.projectId,
          monitors,
          movedAt.get(this.keyOf(incidentId)),
        );

        givenBack.push(incidentId);
      } catch (error) {
        // Still held, as a resolve whose give-back failed leaves them.
        logger.error(
          `Could not give back the monitors of incident ${incidentId.toString()}, which its episode resolved: ${error}`,
          this.logAttributesOf(data.projectId, incidentId),
        );
      }
    }

    if (givenBack.length === 0) {
      return;
    }

    /*
     * OneUptime's own bookkeeping, as IncidentService.recordHoldsMonitors
     * writes it for one: as root, without the update hooks.
     */
    await IncidentService.updateBy({
      query: {
        _id: QueryHelper.any(givenBack),
        projectId: data.projectId,
      },
      data: {
        holdsMonitors: false,
      },
      skip: 0,
      limit: givenBack.length,
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });
  }

  /*
   * The alerts linked to the incident, moved with it as the project's
   * switches say (IncidentAlertService.cascadeIncidentStateToLinkedAlerts):
   * those it moved, into each state. The entry counting them is filed in
   * the incident's feed, and posted to no channel: the incident's own move
   * is not posted to the channels it shares either, and one entry an
   * incident would tell a channel that hears of every incident once an
   * incident.
   */
  private static async moveLinkedAlerts(
    projectId: ObjectID,
    target: TargetState,
    incident: MovedIncident,
  ): Promise<Array<LinkedAlertsMoved>> {
    let moved: Array<LinkedAlertsMoved> = [];

    await this.quietly(projectId, incident.incidentId, async () => {
      moved = await IncidentAlertService.cascadeIncidentStateToLinkedAlerts({
        projectId: projectId,
        incidentId: incident.incidentId,
        incidentStateId: target.id,
        stateChangePosting: {
          sendWorkspaceNotification: false,
          updateKinds: [this.getStateChangeKind(target, incident)],
          /*
           * Nor are the channels the alerts' rules name told of them here:
           * each incident's alerts would be told apart, one message an
           * incident. They are told once for every incident the change
           * moved, from what this hands back (tellLinkedAlertsSharedChannels,
           * #12738).
           */
          tellAlertsSharedChannels: false,
        },
      });
    });

    return moved;
  }

  // The incident's SLA as its move leaves it (IncidentStateTimelineService.trackSlaStateChange).
  private static trackSla(
    projectId: ObjectID,
    target: TargetState,
    incident: MovedIncident,
  ): Promise<void> {
    return IncidentStateTimelineService.trackSlaStateChange({
      incidentId: incident.incidentId,
      projectId: projectId,
      isAcknowledged: target.isAcknowledged,
      isResolved: target.isResolved,
      stateChangedAt: incident.movedAt,
      previousStateWasResolved: this.wasResolved(target, incident),
    });
  }

  /*
   * Which of the incidents have alerts linked to them: one read of their
   * links. Null when there may be more links than one read returns - each
   * incident is asked then, as its own move asks.
   */
  private static async findIncidentsWithLinkedAlerts(data: {
    projectId: ObjectID;
    incidentIds: Array<ObjectID>;
  }): Promise<Set<string> | null> {
    const links: Array<IncidentAlert> = await IncidentAlertService.findBy({
      query: {
        incidentId: QueryHelper.any(data.incidentIds),
        projectId: data.projectId,
      },
      select: {
        incidentId: true,
      },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      props: { isRoot: true },
    });

    if (links.length >= LIMIT_PER_PROJECT) {
      return null;
    }

    const withLinkedAlerts: Set<string> = new Set<string>();

    for (const link of links) {
      if (link.incidentId) {
        withLinkedAlerts.add(this.keyOf(link.incidentId));
      }
    }

    return withLinkedAlerts;
  }

  /*
   * Which of the incidents have an SLA still open - not resolved yet: the
   * only ones an acknowledge or a resolve marks (IncidentSlaService
   * .markResponded, .markResolved). One read of them all. Null when there
   * may be more than one read returns - each incident is asked then, as its
   * own move asks.
   */
  private static async findIncidentsWithOpenSla(data: {
    projectId: ObjectID;
    incidentIds: Array<ObjectID>;
  }): Promise<Set<string> | null> {
    const slas: Array<IncidentSla> = await IncidentSlaService.findBy({
      query: {
        incidentId: QueryHelper.any(data.incidentIds),
        projectId: data.projectId,
        resolvedAt: QueryHelper.isNull(),
      },
      select: {
        incidentId: true,
      },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      props: { isRoot: true },
    });

    if (slas.length >= LIMIT_PER_PROJECT) {
      return null;
    }

    const withOpenSla: Set<string> = new Set<string>();

    for (const sla of slas) {
      if (sla.incidentId) {
        withOpenSla.add(this.keyOf(sla.incidentId));
      }
    }

    return withOpenSla;
  }

  // Whether the incident was resolved in the state it moved from.
  private static wasResolved(
    target: TargetState,
    incident: MovedIncident,
  ): boolean {
    return ResolvedStateUtil.isResolved({
      list: StateListType.IncidentState,
      states: target.states,
      stateId: incident.previousStateId,
    });
  }

  /*
   * Which update the move is for the rules that choose their updates:
   * resolving it, or reopening it, or any other state change.
   */
  private static getStateChangeKind(
    target: TargetState,
    incident: MovedIncident,
  ): NotificationRuleUpdateKind {
    return NotificationRuleUpdates.getStateChangeKind({
      isResolved: target.isResolved,
      wasResolved: this.wasResolved(target, incident),
    });
  }

  // The card each incident's Slack or Microsoft Teams message shows, for those that have one.
  private static async refreshCards(data: {
    projectId: ObjectID;
    target: TargetState;
    incidentIds: Array<ObjectID>;
  }): Promise<void> {
    const incidentIdOfKey: Map<string, ObjectID> = new Map<string, ObjectID>();

    for (const incidentId of data.incidentIds) {
      incidentIdOfKey.set(
        WorkspaceRecordAnnouncementCard.getLiveMessageKey(
          WorkspaceLiveMessageAnnouncementRecordType.Incident,
          incidentId,
        ),
        incidentId,
      );
    }

    const kept: Array<WorkspaceLiveMessage> =
      await WorkspaceLiveMessageService.findBy({
        query: {
          projectId: data.projectId,
          messageKey: QueryHelper.any(Array.from(incidentIdOfKey.keys())),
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
      const incidentId: ObjectID | undefined = incidentIdOfKey.get(
        message.messageKey || "",
      );

      if (incidentId) {
        withCards.set(this.keyOf(incidentId), incidentId);
      }
    }

    await ArrayUtil.forEachWithConcurrency(
      Array.from(withCards.values()),
      FOLLOW_UP_CONCURRENCY,
      async (incidentId: ObjectID): Promise<void> => {
        await this.quietly(data.projectId, incidentId, () => {
          return WorkspaceRecordAnnouncementCard.refresh({
            projectId: data.projectId,
            recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
            recordId: incidentId,
            stateName: data.target.name,
            stateEmoji: data.target.emoji,
            isAcknowledged: data.target.isAcknowledged,
            isResolved: data.target.isResolved,
          });
        });
      },
    );
  }

  // The people following the form request an incident was created by (FormFollowUp).
  private static async tellFormFollowers(data: {
    projectId: ObjectID;
    target: TargetState;
    incidentIds: Array<ObjectID>;
  }): Promise<void> {
    const submissions: Array<FormSubmission> =
      await FormSubmissionService.findBy({
        query: {
          projectId: data.projectId,
          incidentId: QueryHelper.any(data.incidentIds),
        },
        select: {
          incidentId: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      });

    const told: Set<string> = new Set<string>();

    for (const submission of submissions) {
      const incidentId: ObjectID | undefined = submission.incidentId;

      if (!incidentId || told.has(this.keyOf(incidentId))) {
        continue;
      }

      told.add(this.keyOf(incidentId));

      FormFollowUp.tellOfStateChangeInBackground({
        recordType: FormTargetType.Incident,
        recordId: incidentId,
        projectId: data.projectId,
        stateId: data.target.id,
      });
    }
  }

  /*
   * OneUptime AI's investigation of each incident the move resolves - one
   * that was not resolved before it - graded against the root cause people
   * wrote (InvestigationGrader), for those it investigated: one read of
   * their runs.
   */
  private static async gradeInvestigations(data: {
    projectId: ObjectID;
    incidentIds: Array<ObjectID>;
  }): Promise<void> {
    if (data.incidentIds.length === 0) {
      return;
    }

    const runs: Array<AIRun> = await AIRunService.findBy({
      query: {
        projectId: data.projectId,
        runType: AIRunType.Investigation,
        status: AIRunStatus.Completed,
        triggeredByIncidentId: QueryHelper.any(data.incidentIds),
      },
      select: {
        triggeredByIncidentId: true,
      },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      props: { isRoot: true },
    });

    const investigated: Map<string, ObjectID> = new Map<string, ObjectID>();

    for (const run of runs) {
      if (run.triggeredByIncidentId) {
        investigated.set(
          this.keyOf(run.triggeredByIncidentId),
          run.triggeredByIncidentId,
        );
      }
    }

    // Never throws.
    await ArrayUtil.forEachWithConcurrency(
      Array.from(investigated.values()),
      FOLLOW_UP_CONCURRENCY,
      async (incidentId: ObjectID): Promise<void> => {
        await InvestigationGrader.gradeInvestigationOnResolve({
          incidentId: incidentId,
          projectId: data.projectId,
          writtenRootCause: undefined,
        });
      },
    );
  }

  /*
   * AN INCIDENT'S OWN CHANNELS HEAR OF ITS MOVE, AS AN ALERT'S DO (#12682).
   *
   * Each incident with channels of its own - those a rule with "Create a
   * channel for each incident" opened for it - is told there of its move as
   * its own move tells them: its state change, posted to those channels
   * only (onlyRecordChannels), to each whose rule wants a state change; and
   * at the project's last state the message they get before they are
   * archived, then their archive. One incident's channel hears of that
   * incident alone, so however many incidents move, no channel hears of
   * more than one of them here.
   *
   * The existing channels and chats the incidents' rules name are not told
   * here: one that hears of every incident would hear a message for each.
   * It hears of the move from the episode that made it, whose own post says
   * how many of its incidents moved with it - once - or, when no episode
   * rule names it, from tellSharedChannels, once the episode has moved them
   * all (#12717).
   *
   * An incident that has moved on since - a monitor resolving it a moment
   * later - is not told: its later change tells its channels, and this one
   * is not posted after it. Never throws: an incident that cannot be told is
   * logged, and the others are still told.
   */
  private static async tellOwnChannels(data: {
    projectId: ObjectID;
    target: TargetState;
    incidents: Array<MovedIncident>;
  }): Promise<void> {
    await ArrayUtil.forEachWithConcurrency(
      data.incidents.filter((incident: MovedIncident): boolean => {
        return incident.hasOwnChannels;
      }),
      FOLLOW_UP_CONCURRENCY,
      async (incident: MovedIncident): Promise<void> => {
        if (
          !(await this.isStillIn({
            projectId: data.projectId,
            incidentId: incident.incidentId,
            stateId: data.target.id,
          }))
        ) {
          return;
        }

        await this.quietly(data.projectId, incident.incidentId, () => {
          return WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification(
            this.getOwnChannelsMessage({
              projectId: data.projectId,
              target: data.target,
              incident: incident,
            }),
          );
        });

        // Archived once the move was posted in them, as its own move archives them.
        if (data.target.isLast) {
          await this.quietly(data.projectId, incident.incidentId, () => {
            return WorkspaceNotificationRuleService.archiveWorkspaceChannels({
              projectId: data.projectId,
              notificationFor: {
                incidentId: incident.incidentId,
              },
              sendMessageBeforeArchiving: {
                _type: "WorkspacePayloadMarkdown",
                text: IncidentStateTimelineService.getArchiveMessage({
                  incidentNumberDisplay: incident.numberDisplay,
                  incidentLink: incident.link,
                }),
              },
            });
          });
        }
      },
    );
  }

  /*
   * An incident's move, as its own channels are told of it: the line its own
   * move posts, as OneUptime - nobody leads it - and the update it is for
   * the rules that choose their updates (resolving it, or any other state
   * change).
   */
  private static getOwnChannelsMessage(data: {
    projectId: ObjectID;
    target: TargetState;
    incident: IncidentMovedTogether;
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
   * An incident's move, as its own move posts it: the line, and the update
   * it is for the rules that choose their updates.
   */
  private static getMoveMessage(data: {
    projectId: ObjectID;
    target: TargetState;
    incident: IncidentMovedTogether;
  }): WorkspaceMarkdownNotification {
    return {
      projectId: data.projectId,
      notificationFor: {
        incidentId: data.incident.incidentId,
      },
      feedInfoInMarkdown: IncidentStateTimelineService.getStateChangeFeedText({
        stateEmoji: data.target.emoji,
        incidentNumberDisplay: data.incident.numberDisplay,
        incidentLink: data.incident.link,
        stateName: data.target.name,
        rootCause: undefined,
      }).feedInfoInMarkdown,
      workspaceNotification: {
        sendWorkspaceNotification: true,
        updateKinds: [
          NotificationRuleUpdates.getStateChangeKind({
            isResolved: data.target.isResolved,
            wasResolved: ResolvedStateUtil.isResolved({
              list: StateListType.IncidentState,
              states: data.target.states,
              stateId: data.incident.previousStateId,
            }),
          }),
        ],
      },
    };
  }

  /*
   * Whether the incident is in the state it was moved into still. False - and
   * logged - when it cannot be read: its channels are not told then.
   */
  private static async isStillIn(data: {
    projectId: ObjectID;
    incidentId: ObjectID;
    stateId: ObjectID;
  }): Promise<boolean> {
    try {
      const incident: Incident | null = await IncidentService.findOneBy({
        query: {
          _id: data.incidentId,
          projectId: data.projectId,
        },
        select: {
          currentIncidentStateId: true,
        },
        props: { isRoot: true },
      });

      return Boolean(
        incident?.currentIncidentStateId &&
          this.keyOf(incident.currentIncidentStateId) ===
            this.keyOf(data.stateId),
      );
    } catch (error) {
      logger.error(
        `Could not read whether incident ${data.incidentId.toString()} is still in the state it was moved into, so its own channels are not told of the move: ${error}`,
        this.logAttributesOf(data.projectId, data.incidentId),
      );
      return false;
    }
  }

  // Runs a follow-up: one that fails is logged, and never thrown.
  private static async quietly(
    projectId: ObjectID,
    incidentId: ObjectID | null,
    followUp: () => Promise<unknown>,
  ): Promise<void> {
    try {
      await followUp();
    } catch (error) {
      logger.error(
        `Could not finish what follows the move of ${incidentId ? `incident ${incidentId.toString()}` : "incidents moved together"} into a new state: ${error}`,
        incidentId
          ? this.logAttributesOf(projectId, incidentId)
          : ({ projectId: projectId.toString() } as LogAttributes),
      );
    }
  }

  private static keyOf(id: ObjectID): string {
    return id.toString().toLowerCase();
  }

  private static logAttributesOf(
    projectId: ObjectID,
    incidentId: ObjectID,
  ): LogAttributes {
    return {
      projectId: projectId.toString(),
      incidentId: incidentId.toString(),
    } as LogAttributes;
  }
}
