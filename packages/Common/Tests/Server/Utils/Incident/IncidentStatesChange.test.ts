import Incident from "../../../../Models/DatabaseModels/Incident";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import IncidentState from "../../../../Models/DatabaseModels/IncidentState";
import IncidentStateTimeline from "../../../../Models/DatabaseModels/IncidentStateTimeline";
import FormSubmission from "../../../../Models/DatabaseModels/FormSubmission";
import IncidentAlert from "../../../../Models/DatabaseModels/IncidentAlert";
import IncidentSla from "../../../../Models/DatabaseModels/IncidentSla";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import WorkspaceLiveMessage from "../../../../Models/DatabaseModels/WorkspaceLiveMessage";
import { SemaphoreMutex } from "../../../../Server/Infrastructure/Semaphore";
import AIRunService from "../../../../Server/Services/AIRunService";
import IncidentAlertService, {
  LinkedAlertsMoved,
} from "../../../../Server/Services/IncidentAlertService";
import IncidentFeedService, {
  IncidentStateChangeFeedItem,
} from "../../../../Server/Services/IncidentFeedService";
import IncidentMeasurementValueService from "../../../../Server/Services/IncidentMeasurementValueService";
import IncidentService from "../../../../Server/Services/IncidentService";
import IncidentSlaService from "../../../../Server/Services/IncidentSlaService";
import IncidentStateService from "../../../../Server/Services/IncidentStateService";
import IncidentStateTimelineService, {
  INCIDENT_STATE_CHANGE_SUBSCRIBERS_SKIPPED_MESSAGE,
} from "../../../../Server/Services/IncidentStateTimelineService";
import FormSubmissionService from "../../../../Server/Services/FormSubmissionService";
import WorkspaceLiveMessageService from "../../../../Server/Services/WorkspaceLiveMessageService";
import WorkspaceNotificationRuleService from "../../../../Server/Services/WorkspaceNotificationRuleService";
import AIIncidentPostmortemRunner from "../../../../Server/Utils/AI/SRE/IncidentPostmortemRunner";
import InvestigationGrader from "../../../../Server/Utils/AI/SRE/InvestigationGrader";
import IncidentStatesChange, {
  IncidentMovedTogether,
  IncidentsMovedWith,
  IncidentStatesChangeResult,
} from "../../../../Server/Utils/Incident/IncidentStatesChange";
import AlertStatesChange, {
  AlertMovedTogether,
  AlertsMovedWith,
} from "../../../../Server/Utils/Alert/AlertStatesChange";
import AlertState from "../../../../Models/DatabaseModels/AlertState";
import FormFollowUp from "../../../../Server/Utils/Form/FormFollowUp";
import logger from "../../../../Server/Utils/Logger";
import OnCallAcknowledgementTimeout from "../../../../Server/Utils/OnCall/OnCallAcknowledgementTimeout";
import { CreatedRecordType } from "../../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import RecordStateChangeFollowUp from "../../../../Server/Utils/RecordCreatedFollowUp/RecordStateChangeFollowUp";
import StateChangeLock from "../../../../Server/Utils/StateChangeLock";
import WorkspaceRecordAnnouncementCard from "../../../../Server/Utils/Workspace/LiveMessages/WorkspaceRecordAnnouncementCard";
import AIRunStatus from "../../../../Types/AI/AIRunStatus";
import AIRunType from "../../../../Types/AI/AIRunType";
import URL from "../../../../Types/API/URL";
import Color from "../../../../Types/Color";
import { LIMIT_PER_PROJECT } from "../../../../Types/Database/LimitMax";
import OneUptimeDate from "../../../../Types/Date";
import BadDataException from "../../../../Types/Exception/BadDataException";
import FormTargetType from "../../../../Types/Form/FormTargetType";
import ObjectID from "../../../../Types/ObjectID";
import StatusPageSubscriberNotificationStatus from "../../../../Types/StatusPage/StatusPageSubscriberNotificationStatus";
import NotificationRuleEventType from "../../../../Types/Workspace/NotificationRules/EventType";
import { NotificationRuleUpdateKind } from "../../../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import NotificationRuleWorkspaceChannel from "../../../../Types/Workspace/NotificationRules/NotificationRuleWorkspaceChannel";
import { WorkspaceLiveMessageAnnouncementRecordType } from "../../../../Types/Workspace/WorkspaceLiveMessageKey";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { FindOperator } from "typeorm";

// Every failure below is deliberate; @CaptureSpan logs each one's stack.
jest.mock("../../../../Server/Utils/Logger");

/*
 * INCIDENTS MOVED INTO ONE STATE TOGETHER, BY ONEUPTIME (IncidentStatesChange,
 * issue #12683): an incident episode's state change carried over to its
 * incidents, as an alert episode's is to its alerts (AlertStatesChange,
 * #12329, whose tests these follow).
 *
 * Resolving an episode of 500 incidents moved each incident on its own: some
 * twenty statements, a lock and a post to Slack and Microsoft Teams each, in
 * the request that changed the episode. Here the reads and writes are
 * answered as the database and Valkey would answer them, and each test pins
 * what was asked:
 *
 *   - a chunk of incidents is one read of their open timeline rows, one
 *     INSERT of their new rows - the status page's subscribers not told - one
 *     UPDATE ending the rows before them, one UPDATE of their current state
 *     (whose hooks run) and one INSERT of their feed entries, posted to no
 *     channel they share - 500 incidents at a time, so 1,200 incidents are
 *     three of each, not 1,200;
 *   - each incident's own lock, the one a person's change of its state
 *     takes, in the order of the incidents' ids, all given back before any
 *     incident is moved on its own;
 *   - the one state move rule: an incident in that state already, or past
 *     it, is left where it is;
 *   - an incident whose timeline is not as a move expects, or that has
 *     state changes waiting to be posted in its line, is moved on its own,
 *     as it always was;
 *   - a chunk that fails is logged and the next one goes on;
 *   - what follows each move runs afterwards, only for the incidents it
 *     concerns, and never fails the move: as an alert's - its own channels
 *     told and archived at its last state, its metrics, its card, the people
 *     following its form request, OneUptime AI's grading - and what only an
 *     incident's move does: the monitors it holds given back, the alerts
 *     linked to it, its SLA, OneUptime AI's postmortem draft.
 *
 * The Postgres regression test (IncidentEpisodeStateCascadePostgres) counts
 * the statements against a real database.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "7c000000-0000-4000-8000-000000000001",
);
const NOW: Date = new Date("2026-12-03T12:00:00.000Z");
const EARLIER: Date = new Date("2026-12-03T11:00:00.000Z");
const LATER: Date = new Date("2026-12-03T12:05:00.000Z");
const CAUSE: string = "Its episode **was resolved**.";

function stateOf(data: {
  index: number;
  name: string;
  color: string;
  isCreatedState?: boolean;
  isAcknowledgedState?: boolean;
  isResolvedState?: boolean;
}): IncidentState {
  const state: IncidentState = new IncidentState();
  state._id = `7c000000-0000-4000-8000-0000000000a${data.index}`;
  state.projectId = PROJECT_ID;
  state.name = data.name;
  state.color = new Color(data.color);
  state.order = data.index;
  state.isCreatedState = Boolean(data.isCreatedState);
  state.isAcknowledgedState = Boolean(data.isAcknowledgedState);
  state.isResolvedState = Boolean(data.isResolvedState);
  return state;
}

const CREATED: IncidentState = stateOf({
  index: 1,
  name: "Created",
  color: "#ef4444",
  isCreatedState: true,
});
const ACKNOWLEDGED: IncidentState = stateOf({
  index: 2,
  name: "Acknowledged",
  color: "#f59e0b",
  isAcknowledgedState: true,
});
const RESOLVED: IncidentState = stateOf({
  index: 3,
  name: "Resolved",
  color: "#10b981",
  isResolvedState: true,
});
// A state of the project's own after Resolved: resolved too, and the last.
const CLOSED: IncidentState = stateOf({
  index: 4,
  name: "Closed",
  color: "#6b7280",
});
const STATES: Array<IncidentState> = [CREATED, ACKNOWLEDGED, RESOLVED, CLOSED];

// A state the project's list does not hold.
const UNLISTED_STATE_ID: ObjectID = new ObjectID(
  "7c000000-0000-4000-8000-0000000000af",
);

// An open row of an incident's state timeline, as the database holds it.
interface OpenRow {
  id: ObjectID;
  stateId: ObjectID | null;
  startsAt: Date | null;
}

interface WorldIncident {
  id: ObjectID;
  openRows: Array<OpenRow>;
  numberWithPrefix: string | null;
  ownChannels: boolean;
  // State changes waiting to be posted in its line (RecordStateChangeFollowUp).
  waiting: boolean;
  // The monitors it is about, and whether it holds them (Incident.holdsMonitors).
  monitorIds: Array<ObjectID>;
  holdsMonitors: boolean | undefined;
  // Whether alerts are linked to it.
  hasLinkedAlerts: boolean;
  // Whether an SLA of its is still open.
  hasOpenSla: boolean;
}

interface World {
  incidents: Map<string, WorldIncident>;
  // Incidents with a Slack or Microsoft Teams message showing their card.
  withCards: Set<string>;
  // The incident each form submission created, one entry per submission.
  formSubmissionsOf: Array<ObjectID>;
  // Incidents OneUptime AI investigated, its investigation completed.
  investigated: Set<string>;
  // Each incident's current state, as the UPDATE of their current state wrote it.
  currentStates: Map<string, ObjectID>;
  // Incidents moved on to another state since, by a change of their own.
  movedOn: Map<string, ObjectID>;
  // Incidents whose current state cannot be read.
  unreadable: Set<string>;
}

let world: World;
let nextRow: number;

// Every write and lock, in the order they happened.
let events: Array<string>;
let insertedRows: Array<Array<IncidentStateTimeline>>;
let feedItems: Array<Array<IncidentStateChangeFeedItem>>;
let lockNamespaces: Set<string>;
let nullLocks: Set<string>;
let failingInserts: Set<number>;
let failingAloneMoves: Set<string>;
let followUps: Array<Promise<void>>;

let statesRead: jest.SpyInstance;
let stateRead: jest.SpyInstance;
let timelineRead: jest.SpyInstance;
let waitingRead: jest.SpyInstance;
let lockTake: jest.SpyInstance;
let lockGiveBack: jest.SpyInstance;
let rowsInsert: jest.SpyInstance;
let rowsClose: jest.SpyInstance;
let incidentsUpdate: jest.SpyInstance;
let incidentsRead: jest.SpyInstance;
let aloneMove: jest.SpyInstance;
let feedInsert: jest.SpyInstance;
let feedPost: jest.SpyInstance;
let clocks: jest.SpyInstance;
let metricsRefresh: jest.SpyInstance;
let measurementsRecompute: jest.SpyInstance;
let liveMessagesRead: jest.SpyInstance;
let cardRefresh: jest.SpyInstance;
let formSubmissionsRead: jest.SpyInstance;
let formFollowersTold: jest.SpyInstance;
let investigationsRead: jest.SpyInstance;
let investigationGrade: jest.SpyInstance;
let channelsArchive: jest.SpyInstance;
let currentRead: jest.SpyInstance;
let ownChannelsTold: jest.SpyInstance;
let monitorsGivenBack: jest.SpyInstance;
let holdsRecorded: jest.SpyInstance;
let linksRead: jest.SpyInstance;
let linkedAlertsCascade: jest.SpyInstance;
let openSlasRead: jest.SpyInstance;
let slaTracked: jest.SpyInstance;
let mayDraft: jest.SpyInstance;
let postmortemDrafted: jest.SpyInstance;

function keyOf(id: ObjectID | string): string {
  return id.toString().toLowerCase();
}

function incidentIdOf(n: number): ObjectID {
  return new ObjectID(`7c000000-0000-4000-8000-${String(n).padStart(12, "0")}`);
}

// What QueryHelper.any was given, lower-cased.
function idsIn(value: unknown): Set<string> {
  expect(value).toBeInstanceOf(FindOperator);

  const parameters: Array<unknown> = Object.values(
    (value as FindOperator<unknown>).objectLiteralParameters || {},
  );

  return new Set<string>(
    ((parameters[0] as Array<string>) || []).map((id: string): string => {
      return id.toLowerCase();
    }),
  );
}

function sqlOf(value: unknown, alias: string): string {
  expect(value).toBeInstanceOf(FindOperator);

  const getSql: unknown = (value as FindOperator<unknown>).getSql;

  return (getSql as (alias: string) => string)(alias);
}

function linkOf(incidentId: ObjectID): string {
  return `https://oneuptime.test/dashboard/${PROJECT_ID.toString()}/incidents/${incidentId.toString()}`;
}

/*
 * An incident in `state`: one open row of its timeline, started before now -
 * unless `rows` says otherwise.
 */
function addIncident(
  n: number,
  state: IncidentState | null,
  options?: {
    rows?: Array<{ stateId: ObjectID | null; startsAt: Date | null }>;
    numberWithPrefix?: string | null;
    ownChannels?: boolean;
    waiting?: boolean;
    monitorIds?: Array<ObjectID>;
    holdsMonitors?: boolean | undefined;
    hasLinkedAlerts?: boolean;
    hasOpenSla?: boolean;
  },
): ObjectID {
  const id: ObjectID = incidentIdOf(n);

  const rows: Array<{ stateId: ObjectID | null; startsAt: Date | null }> =
    options?.rows ||
    (state ? [{ stateId: new ObjectID(state._id!), startsAt: EARLIER }] : []);

  world.incidents.set(keyOf(id), {
    id: id,
    openRows: rows.map(
      (row: { stateId: ObjectID | null; startsAt: Date | null }): OpenRow => {
        nextRow += 1;
        return {
          id: new ObjectID(
            `7c000000-0000-4000-9000-${String(nextRow).padStart(12, "0")}`,
          ),
          stateId: row.stateId,
          startsAt: row.startsAt,
        };
      },
    ),
    numberWithPrefix:
      options?.numberWithPrefix === undefined ? null : options.numberWithPrefix,
    ownChannels: Boolean(options?.ownChannels),
    waiting: Boolean(options?.waiting),
    monitorIds: options?.monitorIds || [],
    holdsMonitors: options?.holdsMonitors,
    hasLinkedAlerts: Boolean(options?.hasLinkedAlerts),
    hasOpenSla: options?.hasOpenSla !== false,
  });

  return id;
}

function addIncidents(
  count: number,
  state: IncidentState,
  from: number = 1,
): Array<ObjectID> {
  const ids: Array<ObjectID> = [];

  for (let n: number = from; n < from + count; n++) {
    ids.push(addIncident(n, state));
  }

  return ids;
}

function openRowOf(incidentId: ObjectID): OpenRow {
  return world.incidents.get(keyOf(incidentId))!.openRows[0]!;
}

function stateIdOf(state: IncidentState): ObjectID {
  return new ObjectID(state._id!);
}

async function move(
  incidentIds: Array<ObjectID>,
  state: IncidentState | ObjectID,
): Promise<IncidentStatesChangeResult> {
  const result: IncidentStatesChangeResult = await IncidentStatesChange.change({
    projectId: PROJECT_ID,
    incidentStateId: state instanceof ObjectID ? state : stateIdOf(state),
    incidentIds: incidentIds,
    rootCause: CAUSE,
  });

  // Settled before the next test, whose spies it would otherwise call.
  followUps.push(result.followUp);

  return result;
}

function keysOf(ids: Array<ObjectID>): Array<string> {
  return ids.map((id: ObjectID): string => {
    return keyOf(id);
  });
}

beforeEach(() => {
  jest.clearAllMocks();

  world = {
    incidents: new Map<string, WorldIncident>(),
    withCards: new Set<string>(),
    formSubmissionsOf: [],
    investigated: new Set<string>(),
    currentStates: new Map<string, ObjectID>(),
    movedOn: new Map<string, ObjectID>(),
    unreadable: new Set<string>(),
  };
  nextRow = 0;
  events = [];
  insertedRows = [];
  feedItems = [];
  lockNamespaces = new Set<string>();
  nullLocks = new Set<string>();
  failingInserts = new Set<number>();
  failingAloneMoves = new Set<string>();
  followUps = [];

  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);

  statesRead = jest
    .spyOn(IncidentStateService, "getAllIncidentStatesHaving")
    .mockResolvedValue(STATES as never);

  stateRead = jest
    .spyOn(IncidentStateService, "findOneBy")
    .mockImplementation((async (args: {
      query: { _id: ObjectID };
    }): Promise<IncidentState | null> => {
      return (
        STATES.find((state: IncidentState): boolean => {
          return keyOf(state._id!) === keyOf(args.query._id);
        }) || null
      );
    }) as never);

  timelineRead = jest
    .spyOn(IncidentStateTimelineService, "findBy")
    .mockImplementation((async (args: {
      query: { incidentId: unknown; endsAt: unknown };
    }): Promise<Array<IncidentStateTimeline>> => {
      expect(sqlOf(args.query.endsAt, '"endsAt"')).toContain("IS NULL");

      const named: Set<string> = idsIn(args.query.incidentId);
      const rows: Array<IncidentStateTimeline> = [];

      for (const incident of world.incidents.values()) {
        if (!named.has(keyOf(incident.id))) {
          continue;
        }

        for (const open of incident.openRows) {
          const row: IncidentStateTimeline = new IncidentStateTimeline();
          row._id = open.id.toString();
          row.incidentId = incident.id;
          if (open.stateId) {
            row.incidentStateId = open.stateId;
          }
          if (open.startsAt) {
            row.startsAt = open.startsAt;
          }
          rows.push(row);
        }
      }

      return rows;
    }) as never);

  waitingRead = jest
    .spyOn(RecordStateChangeFollowUp, "findRecordsWithWaiting")
    .mockImplementation((async (
      _recordType: CreatedRecordType,
      recordIds: Array<ObjectID>,
    ): Promise<Set<string>> => {
      return new Set<string>(
        recordIds
          .filter((id: ObjectID): boolean => {
            return Boolean(world.incidents.get(keyOf(id))?.waiting);
          })
          .map((id: ObjectID): string => {
            return keyOf(id);
          }),
      );
    }) as never);

  lockTake = jest
    .spyOn(StateChangeLock, "take")
    .mockImplementation((async (data: {
      namespace: string;
      eventId: ObjectID;
    }): Promise<SemaphoreMutex | null> => {
      lockNamespaces.add(data.namespace);
      events.push(`take:${keyOf(data.eventId)}`);

      if (nullLocks.has(keyOf(data.eventId))) {
        return null;
      }

      return { key: keyOf(data.eventId) } as unknown as SemaphoreMutex;
    }) as never);

  lockGiveBack = jest
    .spyOn(StateChangeLock, "giveBack")
    .mockImplementation((async (
      _mutex: SemaphoreMutex | null,
      logAttributes: { incidentId?: string },
    ): Promise<void> => {
      events.push(`giveBack:${keyOf(logAttributes.incidentId || "")}`);
    }) as never);

  rowsInsert = jest
    .spyOn(IncidentStateTimelineService, "createRowsOfStatesChange")
    .mockImplementation((async (
      rows: Array<IncidentStateTimeline>,
    ): Promise<Array<IncidentStateTimeline>> => {
      insertedRows.push(rows);
      events.push("insert");

      if (failingInserts.has(insertedRows.length)) {
        throw new Error("connection reset");
      }

      return rows;
    }) as never);

  rowsClose = jest
    .spyOn(IncidentStateTimelineService, "updateBy")
    .mockImplementation((async (): Promise<number> => {
      events.push("close");
      return 0;
    }) as never);

  /*
   * The incidents' current state, as the move writes it - or that they hold
   * no monitors any more, as the give-back of a resolve writes it.
   */
  incidentsUpdate = jest
    .spyOn(IncidentService, "updateBy")
    .mockImplementation((async (args: {
      query: { _id: unknown };
      data: { currentIncidentStateId?: ObjectID; holdsMonitors?: boolean };
    }): Promise<number> => {
      if (args.data.holdsMonitors === false) {
        events.push(`holdsNone:${Array.from(idsIn(args.query._id)).join(",")}`);
        return 0;
      }

      events.push("current");

      for (const key of idsIn(args.query._id)) {
        world.currentStates.set(key, args.data.currentIncidentStateId!);
      }

      return 0;
    }) as never);

  // Which incidents have alerts linked to them: one read of their links.
  linksRead = jest
    .spyOn(IncidentAlertService, "findBy")
    .mockImplementation((async (args: {
      query: { incidentId: unknown };
    }): Promise<Array<IncidentAlert>> => {
      const asked: Set<string> = idsIn(args.query.incidentId);

      return Array.from(world.incidents.values())
        .filter((incident: WorldIncident): boolean => {
          return incident.hasLinkedAlerts && asked.has(keyOf(incident.id));
        })
        .map((incident: WorldIncident): IncidentAlert => {
          const link: IncidentAlert = new IncidentAlert();
          link.incidentId = incident.id;
          return link;
        });
    }) as never);

  // Where an incident is now, read before its own channels are told.
  currentRead = jest
    .spyOn(IncidentService, "findOneBy")
    .mockImplementation((async (args: {
      query: { _id: ObjectID };
    }): Promise<Incident | null> => {
      const key: string = keyOf(args.query._id);

      if (world.unreadable.has(key)) {
        throw new Error("connection reset");
      }

      const incident: Incident = new Incident();
      incident._id = args.query._id.toString();

      const current: ObjectID | undefined =
        world.movedOn.get(key) || world.currentStates.get(key);

      if (current) {
        incident.currentIncidentStateId = current;
      }

      return incident;
    }) as never);

  ownChannelsTold = jest
    .spyOn(
      WorkspaceNotificationRuleService,
      "sendWorkspaceMarkdownNotification",
    )
    .mockImplementation((async (message: {
      notificationFor: { incidentId: ObjectID };
    }): Promise<void> => {
      events.push(`told:${keyOf(message.notificationFor.incidentId)}`);
    }) as never);

  incidentsRead = jest
    .spyOn(IncidentService, "findBy")
    .mockImplementation((async (args: {
      query: { _id: unknown };
    }): Promise<Array<Incident>> => {
      const named: Set<string> = idsIn(args.query._id);

      return Array.from(world.incidents.values())
        .filter((incident: WorldIncident): boolean => {
          return named.has(keyOf(incident.id));
        })
        .map((worldIncident: WorldIncident): Incident => {
          const incident: Incident = new Incident();
          incident._id = worldIncident.id.toString();
          incident.incidentNumber = Number(
            worldIncident.id.toString().slice(-6),
          );
          if (worldIncident.numberWithPrefix) {
            incident.incidentNumberWithPrefix = worldIncident.numberWithPrefix;
          }
          incident.postUpdatesToWorkspaceChannels = worldIncident.ownChannels
            ? ([
                {
                  id: "C1",
                  name: "incident-channel",
                  notificationRuleId: "r1",
                },
              ] as unknown as Array<NotificationRuleWorkspaceChannel>)
            : [];
          incident.monitors = worldIncident.monitorIds.map(
            (monitorId: ObjectID): Monitor => {
              const monitor: Monitor = new Monitor();
              monitor._id = monitorId.toString();
              return monitor;
            },
          );
          if (worldIncident.holdsMonitors !== undefined) {
            incident.holdsMonitors = worldIncident.holdsMonitors;
          }
          return incident;
        });
    }) as never);

  monitorsGivenBack = jest
    .spyOn(IncidentService, "markMonitorsActiveForMonitoring")
    .mockImplementation((async (
      _projectId: ObjectID,
      monitors: Array<Monitor>,
    ): Promise<void> => {
      events.push(
        `giveBack-monitors:${monitors
          .map((monitor: Monitor): string => {
            return keyOf(monitor._id!);
          })
          .join(",")}`,
      );
    }) as never);

  holdsRecorded = jest
    .spyOn(IncidentService, "recordHoldsMonitors")
    .mockResolvedValue(undefined as never);

  // Each incident's linked alerts moved: none, unless a test says so.
  linkedAlertsCascade = jest
    .spyOn(IncidentAlertService, "cascadeIncidentStateToLinkedAlerts")
    .mockResolvedValue([] as never);

  // Which incidents have an SLA still open: one read of them all.
  openSlasRead = jest
    .spyOn(IncidentSlaService, "findBy")
    .mockImplementation((async (args: {
      query: { incidentId: unknown; resolvedAt: unknown };
    }): Promise<Array<IncidentSla>> => {
      expect(sqlOf(args.query.resolvedAt, "resolvedAt")).toContain("IS NULL");
      const asked: Set<string> = idsIn(args.query.incidentId);

      return Array.from(world.incidents.values())
        .filter((incident: WorldIncident): boolean => {
          return incident.hasOpenSla && asked.has(keyOf(incident.id));
        })
        .map((incident: WorldIncident): IncidentSla => {
          const sla: IncidentSla = new IncidentSla();
          sla.incidentId = incident.id;
          return sla;
        });
    }) as never);

  slaTracked = jest
    .spyOn(IncidentStateTimelineService, "trackSlaStateChange")
    .mockResolvedValue(undefined as never);

  // The project drafts postmortems.
  mayDraft = jest
    .spyOn(AIIncidentPostmortemRunner, "mayDraftInProject")
    .mockResolvedValue(true as never);

  postmortemDrafted = jest
    .spyOn(AIIncidentPostmortemRunner, "draftPostmortemOnResolve")
    .mockResolvedValue(undefined as never);

  jest
    .spyOn(IncidentService, "getIncidentLinkInDashboard")
    .mockImplementation((async (
      _projectId: ObjectID,
      incidentId: ObjectID,
    ): Promise<URL> => {
      return URL.fromString(linkOf(incidentId));
    }) as never);

  aloneMove = jest
    .spyOn(IncidentService, "changeIncidentState")
    .mockImplementation((async (data: {
      incidentId: ObjectID;
    }): Promise<void> => {
      events.push(`alone:${keyOf(data.incidentId)}`);

      if (failingAloneMoves.has(keyOf(data.incidentId))) {
        throw new Error("refused");
      }
    }) as never);

  feedInsert = jest
    .spyOn(IncidentFeedService, "createStateChangeFeedItems")
    .mockImplementation((async (
      items: Array<IncidentStateChangeFeedItem>,
    ): Promise<void> => {
      feedItems.push(items);
      events.push("feed");
    }) as never);

  feedPost = jest
    .spyOn(IncidentFeedService, "createIncidentFeedItem")
    .mockResolvedValue(undefined as never);

  clocks = jest
    .spyOn(OnCallAcknowledgementTimeout, "onRecordsStateChanged")
    .mockImplementation((async (): Promise<void> => {
      events.push("clocks");
    }) as never);

  metricsRefresh = jest
    .spyOn(IncidentService, "refreshIncidentMetrics")
    .mockResolvedValue(undefined as never);

  measurementsRecompute = jest
    .spyOn(IncidentMeasurementValueService, "recomputeForIncident")
    .mockResolvedValue(undefined as never);

  liveMessagesRead = jest
    .spyOn(WorkspaceLiveMessageService, "findBy")
    .mockImplementation((async (args: {
      query: { messageKey: unknown };
    }): Promise<Array<WorkspaceLiveMessage>> => {
      const asked: Set<string> = idsIn(args.query.messageKey);

      return Array.from(world.withCards)
        .map((key: string): string => {
          return WorkspaceRecordAnnouncementCard.getLiveMessageKey(
            WorkspaceLiveMessageAnnouncementRecordType.Incident,
            new ObjectID(key),
          );
        })
        .filter((messageKey: string): boolean => {
          return asked.has(messageKey.toLowerCase());
        })
        .map((messageKey: string): WorkspaceLiveMessage => {
          const message: WorkspaceLiveMessage = new WorkspaceLiveMessage();
          message.messageKey = messageKey;
          return message;
        });
    }) as never);

  cardRefresh = jest
    .spyOn(WorkspaceRecordAnnouncementCard, "refresh")
    .mockResolvedValue(undefined as never);

  formSubmissionsRead = jest
    .spyOn(FormSubmissionService, "findBy")
    .mockImplementation((async (args: {
      query: { incidentId: unknown };
    }): Promise<Array<FormSubmission>> => {
      const asked: Set<string> = idsIn(args.query.incidentId);

      return world.formSubmissionsOf
        .filter((incidentId: ObjectID): boolean => {
          return asked.has(keyOf(incidentId));
        })
        .map((incidentId: ObjectID): FormSubmission => {
          const submission: FormSubmission = new FormSubmission();
          submission.incidentId = incidentId;
          return submission;
        });
    }) as never);

  formFollowersTold = jest
    .spyOn(FormFollowUp, "tellOfStateChangeInBackground")
    .mockImplementation((() => {
      // told
    }) as never);

  investigationsRead = jest
    .spyOn(AIRunService, "findBy")
    .mockImplementation((async (args: {
      query: { triggeredByIncidentId: unknown };
    }): Promise<Array<AIRun>> => {
      const asked: Set<string> = idsIn(args.query.triggeredByIncidentId);

      return Array.from(world.investigated)
        .filter((key: string): boolean => {
          return asked.has(key);
        })
        .map((key: string): AIRun => {
          const run: AIRun = new AIRun();
          run.triggeredByIncidentId = new ObjectID(key);
          return run;
        });
    }) as never);

  investigationGrade = jest
    .spyOn(InvestigationGrader, "gradeInvestigationOnResolve")
    .mockResolvedValue(undefined as never);

  channelsArchive = jest
    .spyOn(WorkspaceNotificationRuleService, "archiveWorkspaceChannels")
    .mockImplementation((async (data: {
      notificationFor: { incidentId: ObjectID };
    }): Promise<void> => {
      events.push(`archived:${keyOf(data.notificationFor.incidentId)}`);
    }) as never);
});

afterEach(async () => {
  await Promise.all(followUps);
  jest.restoreAllMocks();
});

describe("incidents moved together", () => {
  test("a chunk is one read of their open rows, one INSERT of their new rows, one UPDATE ending the rows before, one UPDATE of their current state", async () => {
    const ids: Array<ObjectID> = addIncidents(3, CREATED);

    const result: IncidentStatesChangeResult = await move(ids, ACKNOWLEDGED);

    expect(keysOf(result.movedIncidentIds)).toEqual(keysOf(ids));
    expect(result.movedAloneIncidentIds).toEqual([]);
    expect(result.failedIncidentIds).toEqual([]);

    // Their open rows, read once, as OneUptime.
    expect(timelineRead).toHaveBeenCalledTimes(1);
    const read: {
      query: { projectId: ObjectID; incidentId: unknown };
      props: { isRoot?: boolean };
    } = timelineRead.mock.calls[0][0];
    expect(read.query.projectId).toEqual(PROJECT_ID);
    expect(Array.from(idsIn(read.query.incidentId))).toEqual(keysOf(ids));
    expect(read.props.isRoot).toBe(true);

    // In the order one incident's move writes them, then its feed and clocks.
    expect(
      events.filter((event: string): boolean => {
        return !event.startsWith("take:") && !event.startsWith("giveBack:");
      }),
    ).toEqual(["insert", "close", "current", "feed", "clocks"]);

    // Nobody moved on their own, and nothing posted to Slack or Microsoft Teams.
    expect(aloneMove).not.toHaveBeenCalled();
    expect(feedPost).not.toHaveBeenCalled();
  });

  test("each new row starts now, in the new state, as OneUptime, with the cause given and nobody notified", async () => {
    const ids: Array<ObjectID> = addIncidents(2, CREATED);

    await move(ids, RESOLVED);

    expect(insertedRows).toHaveLength(1);
    expect(insertedRows[0]).toHaveLength(2);

    insertedRows[0]!.forEach((row: IncidentStateTimeline, index: number) => {
      expect(row.projectId).toEqual(PROJECT_ID);
      expect(keyOf(row.incidentId!)).toBe(keyOf(ids[index]!));
      expect(keyOf(row.incidentStateId!)).toBe(keyOf(RESOLVED._id!));
      expect(row.startsAt).toEqual(NOW);
      expect(row.endsAt).toBeUndefined();
      expect(row.isOwnerNotified).toBe(true);
      expect(row.rootCause).toBe(CAUSE);
      expect(row.createdByUserId).toBeUndefined();

      /*
       * Nor the status page's subscribers: the row says so, as a change
       * that notifies none says it (StateChangeSubscriberNotification).
       */
      expect(row.shouldStatusPageSubscribersBeNotified).toBe(false);
      expect(row.subscriberNotificationStatus).toBe(
        StatusPageSubscriberNotificationStatus.Skipped,
      );
      expect(row.subscriberNotificationStatusMessage).toBe(
        INCIDENT_STATE_CHANGE_SUBSCRIBERS_SKIPPED_MESSAGE,
      );
    });
  });

  test("the rows before them end where the new ones start, only while still open, without hooks", async () => {
    const ids: Array<ObjectID> = addIncidents(2, ACKNOWLEDGED);

    await move(ids, RESOLVED);

    expect(rowsClose).toHaveBeenCalledTimes(1);
    const close: {
      query: { _id: unknown; projectId: ObjectID; endsAt: unknown };
      data: { endsAt: Date };
      limit: number;
      props: { isRoot?: boolean; ignoreHooks?: boolean };
    } = rowsClose.mock.calls[0][0];

    expect(Array.from(idsIn(close.query._id))).toEqual(
      ids.map((id: ObjectID): string => {
        return keyOf(openRowOf(id).id);
      }),
    );
    expect(close.query.projectId).toEqual(PROJECT_ID);
    // A row a change made at the same moment ended already is left as it is.
    expect(sqlOf(close.query.endsAt, '"endsAt"')).toBe('("endsAt" IS NULL)');
    expect(close.data).toEqual({ endsAt: NOW });
    expect(close.limit).toBe(2);
    expect(close.props).toEqual({ isRoot: true, ignoreHooks: true });
  });

  test("their current state is one UPDATE whose hooks run, as for one incident's move", async () => {
    const ids: Array<ObjectID> = addIncidents(2, CREATED);

    await move(ids, ACKNOWLEDGED);

    expect(incidentsUpdate).toHaveBeenCalledTimes(1);
    const write: {
      query: { _id: unknown; projectId: ObjectID };
      data: { currentIncidentStateId: ObjectID };
      limit: number;
      props: { isRoot?: boolean; ignoreHooks?: boolean };
    } = incidentsUpdate.mock.calls[0][0];

    expect(Array.from(idsIn(write.query._id))).toEqual(keysOf(ids));
    expect(write.query.projectId).toEqual(PROJECT_ID);
    expect(keyOf(write.data.currentIncidentStateId)).toBe(
      keyOf(ACKNOWLEDGED._id!),
    );
    expect(write.limit).toBe(2);
    // The audit log, workflows, open dashboards and the monitors that raised them.
    expect(write.props).toEqual({ isRoot: true });
  });

  test("1,200 incidents are moved 500 at a time: three of each statement, not 1,200, and the states read once", async () => {
    const ids: Array<ObjectID> = addIncidents(1200, CREATED);

    const result: IncidentStatesChangeResult = await move(ids, RESOLVED);

    expect(IncidentStatesChange.CHUNK_SIZE).toBe(500);
    expect(result.movedIncidentIds).toHaveLength(1200);
    expect(keysOf(result.movedIncidentIds)).toEqual(keysOf(ids));

    expect(statesRead).toHaveBeenCalledTimes(1);
    expect(stateRead).toHaveBeenCalledTimes(1);
    expect(timelineRead).toHaveBeenCalledTimes(3);
    expect(waitingRead).toHaveBeenCalledTimes(3);
    expect(
      insertedRows.map((rows: Array<IncidentStateTimeline>): number => {
        return rows.length;
      }),
    ).toEqual([500, 500, 200]);
    expect(rowsClose).toHaveBeenCalledTimes(3);
    expect(
      feedItems.map((items: Array<IncidentStateChangeFeedItem>): number => {
        return items.length;
      }),
    ).toEqual([500, 500, 200]);
    expect(clocks).toHaveBeenCalledTimes(3);
    expect(aloneMove).not.toHaveBeenCalled();

    await result.followUp;

    // Their current state, once a chunk.
    expect(
      events.filter((event: string): boolean => {
        return event === "current";
      }),
    ).toHaveLength(3);

    /*
     * The incidents read once a chunk, for their feed entries; then once
     * more, all 1,200, for the monitors those the move resolves hold - and
     * that none of them holds any now, in one statement. Their links read
     * once too.
     */
    expect(incidentsRead).toHaveBeenCalledTimes(4);
    expect(
      incidentsRead.mock.calls.map(
        (call: Array<{ select: Record<string, unknown> }>): boolean => {
          return Boolean(call[0]!.select["holdsMonitors"]);
        },
      ),
    ).toEqual([false, false, false, true]);
    expect(
      events.filter((event: string): boolean => {
        return event.startsWith("holdsNone:");
      }),
    ).toHaveLength(1);
    expect(linksRead).toHaveBeenCalledTimes(1);
    expect(linkedAlertsCascade).not.toHaveBeenCalled();
    // Their SLAs, and whether the project drafts postmortems, read once too.
    expect(openSlasRead).toHaveBeenCalledTimes(1);
    expect(mayDraft).toHaveBeenCalledTimes(1);
  });

  test("the state's list is read so it holds the state the incidents move into", async () => {
    const ids: Array<ObjectID> = addIncidents(1, CREATED);

    await move(ids, ACKNOWLEDGED);

    expect(statesRead).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      stateId: stateIdOf(ACKNOWLEDGED),
    });
  });

  test("each incident is moved once, however often it is named", async () => {
    const first: ObjectID = addIncident(1, CREATED);
    const second: ObjectID = addIncident(2, CREATED);

    const result: IncidentStatesChangeResult = await move(
      [first, new ObjectID(first.toString().toUpperCase()), second, first],
      ACKNOWLEDGED,
    );

    expect(keysOf(result.movedIncidentIds)).toEqual(keysOf([first, second]));
    expect(insertedRows[0]).toHaveLength(2);
    expect(lockTake).toHaveBeenCalledTimes(2);
  });

  test("no incidents: nothing is read, nothing is written", async () => {
    const result: IncidentStatesChangeResult = await move([], ACKNOWLEDGED);

    expect(result.movedIncidentIds).toEqual([]);
    await expect(result.followUp).resolves.toBeUndefined();
    expect(statesRead).not.toHaveBeenCalled();
    expect(stateRead).not.toHaveBeenCalled();
    expect(timelineRead).not.toHaveBeenCalled();
    expect(lockTake).not.toHaveBeenCalled();
    expect(rowsInsert).not.toHaveBeenCalled();
  });

  test("a state that is not the project's is refused, and nothing is locked or written", async () => {
    const ids: Array<ObjectID> = addIncidents(2, CREATED);

    await expect(move(ids, UNLISTED_STATE_ID)).rejects.toBeInstanceOf(
      BadDataException,
    );

    expect(lockTake).not.toHaveBeenCalled();
    expect(timelineRead).not.toHaveBeenCalled();
    expect(rowsInsert).not.toHaveBeenCalled();
    expect(incidentsUpdate).not.toHaveBeenCalled();
    expect(aloneMove).not.toHaveBeenCalled();
  });
});

describe("each incident's own lock", () => {
  test("is the one a change of its state takes, taken in the order of the incidents' ids, and given back however the chunk ends", async () => {
    const ids: Array<ObjectID> = [
      addIncident(3, CREATED),
      addIncident(1, CREATED),
      addIncident(2, CREATED),
    ];

    await move(ids, ACKNOWLEDGED);

    // IncidentStateTimelineService.onBeforeCreate takes "IncidentStateTimeline.create".
    expect(Array.from(lockNamespaces)).toEqual([
      "IncidentStateTimeline.create",
    ]);

    const taken: Array<string> = events.filter((event: string): boolean => {
      return event.startsWith("take:");
    });
    expect(taken).toEqual(
      [1, 2, 3].map((n: number): string => {
        return `take:${keyOf(incidentIdOf(n))}`;
      }),
    );

    // Held while the moves are read and written, then every one given back.
    const lastTake: number = events.lastIndexOf(taken[2]!);
    const firstGiveBack: number = events.findIndex((event: string) => {
      return event.startsWith("giveBack:");
    });
    expect(events.indexOf("insert")).toBeGreaterThan(lastTake);
    expect(events.indexOf("current")).toBeLessThan(firstGiveBack);
    expect(lockGiveBack).toHaveBeenCalledTimes(3);
  });

  test("every lock is given back before any incident is moved on its own: that move takes the same lock", async () => {
    const together: ObjectID = addIncident(1, CREATED);
    const alone: ObjectID = addIncident(2, null);

    await move([together, alone], ACKNOWLEDGED);

    const aloneAt: number = events.indexOf(`alone:${keyOf(alone)}`);
    expect(aloneAt).toBeGreaterThan(
      events.indexOf(`giveBack:${keyOf(together)}`),
    );
    expect(aloneAt).toBeGreaterThan(events.indexOf(`giveBack:${keyOf(alone)}`));
  });

  test("a lock that cannot be had does not stop the move, as it does not stop one incident's", async () => {
    const ids: Array<ObjectID> = addIncidents(2, CREATED);
    nullLocks.add(keyOf(ids[1]!));

    const result: IncidentStatesChangeResult = await move(ids, ACKNOWLEDGED);

    expect(keysOf(result.movedIncidentIds)).toEqual(keysOf(ids));
    expect(insertedRows[0]).toHaveLength(2);
  });
});

describe("the one state move rule", () => {
  test("an incident in that state already, or past it, is left where it is", async () => {
    const created: ObjectID = addIncident(1, CREATED);
    const acknowledged: ObjectID = addIncident(2, ACKNOWLEDGED);
    const resolved: ObjectID = addIncident(3, RESOLVED);
    const closed: ObjectID = addIncident(4, CLOSED);

    const result: IncidentStatesChangeResult = await move(
      [created, acknowledged, resolved, closed],
      ACKNOWLEDGED,
    );

    expect(keysOf(result.movedIncidentIds)).toEqual([keyOf(created)]);
    expect(result.movedAloneIncidentIds).toEqual([]);
    expect(result.failedIncidentIds).toEqual([]);
    expect(
      insertedRows[0]!.map((row: IncidentStateTimeline): string => {
        return keyOf(row.incidentId!);
      }),
    ).toEqual([keyOf(created)]);
    expect(aloneMove).not.toHaveBeenCalled();
  });

  test("a chunk with every incident there already writes nothing, and nothing follows", async () => {
    const ids: Array<ObjectID> = [
      addIncident(1, RESOLVED),
      addIncident(2, CLOSED),
    ];

    const result: IncidentStatesChangeResult = await move(ids, RESOLVED);
    await result.followUp;

    expect(result.movedIncidentIds).toEqual([]);
    expect(rowsInsert).not.toHaveBeenCalled();
    expect(rowsClose).not.toHaveBeenCalled();
    expect(incidentsUpdate).not.toHaveBeenCalled();
    expect(feedInsert).not.toHaveBeenCalled();
    expect(clocks).not.toHaveBeenCalled();
    expect(metricsRefresh).not.toHaveBeenCalled();
    // Each lock taken is given back all the same.
    expect(lockGiveBack).toHaveBeenCalledTimes(2);
  });
});

describe("an incident moved on its own, as it always was", () => {
  test.each([
    {
      why: "it has no open row",
      rows: [],
      waiting: false,
    },
    {
      why: "it has two open rows",
      rows: [
        { stateId: stateIdOf(CREATED), startsAt: EARLIER },
        { stateId: stateIdOf(ACKNOWLEDGED), startsAt: EARLIER },
      ],
      waiting: false,
    },
    {
      why: "its open row starts after now",
      rows: [{ stateId: stateIdOf(CREATED), startsAt: LATER }],
      waiting: false,
    },
    {
      why: "its open row has no start",
      rows: [{ stateId: stateIdOf(CREATED), startsAt: null }],
      waiting: false,
    },
    {
      why: "its open row is in a state the project's list does not hold",
      rows: [{ stateId: UNLISTED_STATE_ID, startsAt: EARLIER }],
      waiting: false,
    },
    {
      why: "state changes of it wait to be posted in its line",
      rows: [{ stateId: stateIdOf(CREATED), startsAt: EARLIER }],
      waiting: true,
    },
  ])(
    "when $why: as OneUptime, nobody notified, with the same cause",
    async ({
      rows,
      waiting,
    }: {
      rows: Array<{ stateId: ObjectID | null; startsAt: Date | null }>;
      waiting: boolean;
    }) => {
      const together: ObjectID = addIncident(1, CREATED);
      const alone: ObjectID = addIncident(2, null, {
        rows: rows,
        waiting: waiting,
      });

      const result: IncidentStatesChangeResult = await move(
        [together, alone],
        RESOLVED,
      );

      expect(keysOf(result.movedIncidentIds)).toEqual([keyOf(together)]);
      expect(keysOf(result.movedAloneIncidentIds)).toEqual([keyOf(alone)]);
      expect(result.failedIncidentIds).toEqual([]);

      expect(aloneMove).toHaveBeenCalledTimes(1);
      expect(aloneMove).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        incidentId: alone,
        incidentStateId: stateIdOf(RESOLVED),
        // The status page's subscribers are not told, as the episode never told them.
        shouldNotifyStatusPageSubscribers: false,
        isSubscribersNotified: false,
        notifyOwners: false,
        rootCause: CAUSE,
        stateChangeLog: undefined,
        props: { isRoot: true },
      });

      // Not among the rows written together, nor their feed or clocks.
      expect(
        insertedRows[0]!.map((row: IncidentStateTimeline): string => {
          return keyOf(row.incidentId!);
        }),
      ).toEqual([keyOf(together)]);
      expect(feedItems[0]).toHaveLength(1);
      expect(clocks.mock.calls[0][0].records).toHaveLength(1);
    },
  );

  test("whether state changes wait in their lines is asked once a chunk, for every incident of it", async () => {
    const ids: Array<ObjectID> = addIncidents(3, CREATED);

    await move(ids, ACKNOWLEDGED);

    expect(waitingRead).toHaveBeenCalledTimes(1);
    expect(waitingRead.mock.calls[0][0]).toBe(CreatedRecordType.Incident);
    expect(keysOf(waitingRead.mock.calls[0][1])).toEqual(keysOf(ids));
  });

  test("one that fails is logged and counted as failed, and the next is still moved", async () => {
    const failing: ObjectID = addIncident(1, null);
    const next: ObjectID = addIncident(2, null);
    failingAloneMoves.add(keyOf(failing));

    const result: IncidentStatesChangeResult = await move(
      [failing, next],
      ACKNOWLEDGED,
    );

    expect(keysOf(result.failedIncidentIds)).toEqual([keyOf(failing)]);
    expect(keysOf(result.movedAloneIncidentIds)).toEqual([keyOf(next)]);
    expect(logger.error).toHaveBeenCalled();
  });
});

describe("a chunk that cannot be written", () => {
  test("is logged, its incidents counted as failed, its locks given back - and the next chunk goes on", async () => {
    const ids: Array<ObjectID> = addIncidents(501, CREATED);
    failingInserts.add(1);

    const result: IncidentStatesChangeResult = await move(ids, ACKNOWLEDGED);

    expect(keysOf(result.failedIncidentIds)).toEqual(keysOf(ids.slice(0, 500)));
    expect(keysOf(result.movedIncidentIds)).toEqual([keyOf(ids[500]!)]);
    expect(logger.error).toHaveBeenCalled();

    expect(lockGiveBack).toHaveBeenCalledTimes(501);
    // Only the second chunk is ended, written, recorded and clocked.
    expect(rowsClose).toHaveBeenCalledTimes(1);
    expect(incidentsUpdate).toHaveBeenCalledTimes(1);
    expect(feedItems).toHaveLength(1);
    expect(feedItems[0]).toHaveLength(1);
    expect(clocks).toHaveBeenCalledTimes(1);
  });
});

describe("each moved incident's feed entry", () => {
  test.each([
    { target: ACKNOWLEDGED, emoji: "👀" },
    { target: RESOLVED, emoji: "✅" },
    { target: CLOSED, emoji: "✅" },
  ])(
    "into $target.name: worded as its own move words it, in one INSERT, filed without a post of its own",
    async ({ target, emoji }: { target: IncidentState; emoji: string }) => {
      const prefixed: ObjectID = addIncident(7, CREATED, {
        numberWithPrefix: "INC-7",
      });
      const plain: ObjectID = addIncident(8, CREATED);

      await move([prefixed, plain], target);

      expect(feedItems).toHaveLength(1);
      expect(feedItems[0]).toEqual([
        {
          incidentId: prefixed,
          projectId: PROJECT_ID,
          displayColor: target.color,
          postedAt: NOW,
          ...IncidentStateTimelineService.getStateChangeFeedText({
            stateEmoji: emoji,
            incidentNumberDisplay: "INC-7",
            incidentLink: linkOf(prefixed),
            stateName: target.name!,
            rootCause: CAUSE,
          }),
        },
        {
          incidentId: plain,
          projectId: PROJECT_ID,
          displayColor: target.color,
          postedAt: NOW,
          ...IncidentStateTimelineService.getStateChangeFeedText({
            stateEmoji: emoji,
            incidentNumberDisplay: "#8",
            incidentLink: linkOf(plain),
            stateName: target.name!,
            rootCause: CAUSE,
          }),
        },
      ]);

      const first: IncidentStateChangeFeedItem = feedItems[0]![0]!;
      expect(first.feedInfoInMarkdown.startsWith(emoji)).toBe(true);
      expect(first.feedInfoInMarkdown).toContain(target.name!);
      expect(first.moreInformationInMarkdown).toContain("Cause:");

      /*
       * Not posted where the incidents' rules post: their episode or incident
       * counts them, once. Their own channels are told apart (#12682).
       */
      expect(feedPost).not.toHaveBeenCalled();
    },
  );
});

describe("the on-call policies that page again after an acknowledgement", () => {
  test("are told once a chunk, of each incident moved together and the state it moved from", async () => {
    const created: ObjectID = addIncident(1, CREATED);
    const acknowledged: ObjectID = addIncident(2, ACKNOWLEDGED);
    const left: ObjectID = addIncident(3, RESOLVED);
    const alone: ObjectID = addIncident(4, null);

    await move([created, acknowledged, left, alone], RESOLVED);

    expect(clocks).toHaveBeenCalledTimes(1);
    expect(clocks).toHaveBeenCalledWith({
      kind: "incident",
      projectId: PROJECT_ID,
      stateId: stateIdOf(RESOLVED),
      records: [
        { recordId: created, previousStateId: stateIdOf(CREATED) },
        { recordId: acknowledged, previousStateId: stateIdOf(ACKNOWLEDGED) },
      ],
    });
  });
});

describe("what follows the moves", () => {
  test("each moved incident's metrics and measurements are worked out again; one that fails does not stop the others", async () => {
    const ids: Array<ObjectID> = addIncidents(3, CREATED);
    const alone: ObjectID = addIncident(9, null);
    metricsRefresh.mockImplementation((async (data: {
      incidentId: ObjectID;
    }): Promise<void> => {
      if (keyOf(data.incidentId) === keyOf(ids[0]!)) {
        throw new Error("metrics down");
      }
    }) as never);

    const result: IncidentStatesChangeResult = await move(
      [...ids, alone],
      ACKNOWLEDGED,
    );
    await expect(result.followUp).resolves.toBeUndefined();

    // The incident moved on its own has them worked out by its own move.
    expect(
      metricsRefresh.mock.calls.map(
        (call: Array<{ incidentId: ObjectID }>): string => {
          return keyOf(call[0]!.incidentId);
        },
      ),
    ).toEqual(keysOf(ids));
    expect(
      measurementsRecompute.mock.calls.map(
        (call: Array<{ incidentId: ObjectID }>): string => {
          return keyOf(call[0]!.incidentId);
        },
      ),
    ).toEqual(keysOf(ids));
    expect(logger.error).toHaveBeenCalled();
  });

  test("the card is refreshed for the incidents whose Slack or Microsoft Teams message shows one, and only those", async () => {
    const ids: Array<ObjectID> = addIncidents(3, CREATED);
    world.withCards.add(keyOf(ids[1]!));

    const result: IncidentStatesChangeResult = await move(ids, ACKNOWLEDGED);
    await result.followUp;

    // Which have one, asked once for them all.
    expect(liveMessagesRead).toHaveBeenCalledTimes(1);
    expect(cardRefresh).toHaveBeenCalledTimes(1);
    expect(cardRefresh).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
      recordId: ids[1],
      stateName: "Acknowledged",
      stateEmoji: "👀",
      isAcknowledged: true,
      isResolved: false,
    });
  });

  test("the people following the form request an incident came from are told once", async () => {
    const ids: Array<ObjectID> = addIncidents(3, CREATED);
    world.formSubmissionsOf = [ids[0]!, ids[0]!, ids[2]!];

    const result: IncidentStatesChangeResult = await move(ids, RESOLVED);
    await result.followUp;

    expect(formSubmissionsRead).toHaveBeenCalledTimes(1);
    expect(formFollowersTold).toHaveBeenCalledTimes(2);
    expect(formFollowersTold).toHaveBeenCalledWith({
      recordType: FormTargetType.Incident,
      recordId: ids[0],
      projectId: PROJECT_ID,
      stateId: stateIdOf(RESOLVED),
    });
    expect(formFollowersTold).toHaveBeenCalledWith({
      recordType: FormTargetType.Incident,
      recordId: ids[2],
      projectId: PROJECT_ID,
      stateId: stateIdOf(RESOLVED),
    });
  });

  test("a move that resolves them grades OneUptime AI's completed investigations of the incidents it investigated", async () => {
    const investigated: ObjectID = addIncident(1, CREATED);
    const notInvestigated: ObjectID = addIncident(2, ACKNOWLEDGED);
    world.investigated.add(keyOf(investigated));

    const result: IncidentStatesChangeResult = await move(
      [investigated, notInvestigated],
      RESOLVED,
    );
    await result.followUp;

    expect(investigationsRead).toHaveBeenCalledTimes(1);
    const read: {
      query: {
        projectId: ObjectID;
        runType: AIRunType;
        status: AIRunStatus;
        triggeredByIncidentId: unknown;
      };
    } = investigationsRead.mock.calls[0][0];
    expect(read.query.projectId).toEqual(PROJECT_ID);
    expect(read.query.runType).toBe(AIRunType.Investigation);
    expect(read.query.status).toBe(AIRunStatus.Completed);
    expect(Array.from(idsIn(read.query.triggeredByIncidentId))).toEqual(
      keysOf([investigated, notInvestigated]),
    );

    expect(investigationGrade).toHaveBeenCalledTimes(1);
    expect(investigationGrade).toHaveBeenCalledWith({
      incidentId: investigated,
      projectId: PROJECT_ID,
      writtenRootCause: undefined,
    });
  });

  test("only the incidents the move resolves are graded, not those resolved before it", async () => {
    const resolvedBefore: ObjectID = addIncident(1, RESOLVED);
    const resolvedNow: ObjectID = addIncident(2, ACKNOWLEDGED);
    world.investigated.add(keyOf(resolvedBefore));
    world.investigated.add(keyOf(resolvedNow));

    const result: IncidentStatesChangeResult = await move(
      [resolvedBefore, resolvedNow],
      CLOSED,
    );
    await result.followUp;

    expect(
      Array.from(
        idsIn(investigationsRead.mock.calls[0][0].query.triggeredByIncidentId),
      ),
    ).toEqual([keyOf(resolvedNow)]);
    expect(investigationGrade).toHaveBeenCalledTimes(1);
    expect(investigationGrade.mock.calls[0][0].incidentId).toEqual(resolvedNow);
  });

  test("a move into the project's last state archives each incident's own channels, telling them first", async () => {
    const withChannels: ObjectID = addIncident(5, CREATED, {
      numberWithPrefix: "INC-5",
      ownChannels: true,
    });
    const withoutChannels: ObjectID = addIncident(6, CREATED);

    const result: IncidentStatesChangeResult = await move(
      [withChannels, withoutChannels],
      CLOSED,
    );
    await result.followUp;

    expect(channelsArchive).toHaveBeenCalledTimes(1);
    expect(channelsArchive).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      notificationFor: { incidentId: withChannels },
      sendMessageBeforeArchiving: {
        _type: "WorkspacePayloadMarkdown",
        text: IncidentStateTimelineService.getArchiveMessage({
          incidentNumberDisplay: "INC-5",
          incidentLink: linkOf(withChannels),
        }),
      },
    });

    // Told of the move first, as its own move tells them (#12682).
    expect(
      events.filter((event: string): boolean => {
        return event.startsWith("told:") || event.startsWith("archived:");
      }),
    ).toEqual([
      `told:${keyOf(withChannels)}`,
      `archived:${keyOf(withChannels)}`,
    ]);
  });

  test("a move into Acknowledged grades nothing and archives nothing", async () => {
    const ids: Array<ObjectID> = addIncidents(2, CREATED, 1);
    world.investigated.add(keyOf(ids[0]!));
    world.incidents.get(keyOf(ids[1]!))!.ownChannels = true;

    const result: IncidentStatesChangeResult = await move(ids, ACKNOWLEDGED);
    await result.followUp;

    expect(investigationsRead).not.toHaveBeenCalled();
    expect(investigationGrade).not.toHaveBeenCalled();
    expect(channelsArchive).not.toHaveBeenCalled();
  });

  test("a move into Resolved, not the last state, archives nothing", async () => {
    addIncident(1, CREATED, { ownChannels: true });

    const result: IncidentStatesChangeResult = await move(
      [incidentIdOf(1)],
      RESOLVED,
    );
    await result.followUp;

    expect(channelsArchive).not.toHaveBeenCalled();
  });

  test("never fails: a part that cannot run is logged, and the parts after it still run", async () => {
    const ids: Array<ObjectID> = addIncidents(2, CREATED);
    world.formSubmissionsOf = [ids[0]!];
    liveMessagesRead.mockImplementation((async (): Promise<void> => {
      throw new Error("connection reset");
    }) as never);

    const result: IncidentStatesChangeResult = await move(ids, RESOLVED);

    await expect(result.followUp).resolves.toBeUndefined();
    expect(cardRefresh).not.toHaveBeenCalled();
    expect(formFollowersTold).toHaveBeenCalledTimes(1);
    expect(logger.error).toHaveBeenCalled();
  });

  test("runs on its own: the moves are written and returned without waiting for it", async () => {
    const ids: Array<ObjectID> = addIncidents(2, CREATED);
    const pending: Array<() => void> = [];
    metricsRefresh.mockImplementation((() => {
      return new Promise<void>((resolve: () => void) => {
        pending.push(resolve);
      });
    }) as never);

    const result: IncidentStatesChangeResult = await move(ids, ACKNOWLEDGED);
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });

    // Returned, written, while the metrics are still being worked out.
    expect(keysOf(result.movedIncidentIds)).toEqual(keysOf(ids));
    expect(events).toContain("current");
    expect(pending).toHaveLength(2);
    expect(liveMessagesRead).not.toHaveBeenCalled();

    for (const finish of pending) {
      finish();
    }
    await result.followUp;

    expect(liveMessagesRead).toHaveBeenCalledTimes(1);
  });
});

/*
 * AN ALERT'S OWN CHANNELS HEAR OF ITS MOVE AGAIN (#12682).
 *
 * #12329 posted the incidents' moves nowhere, so a channel that hears of every
 * incident is not told a thousand times. An incident's own channel - one a rule
 * with "Create a channel for each incident" opened for it - heard nothing then
 * of its episode acknowledging it. Now it is told, as the incident's own move
 * tells it, and only it: the existing channels and chats its rules name are
 * left out (onlyRecordChannels), and hear of the move from the episode or
 * incident that made it, once.
 */
describe("each moved incident's own channels", () => {
  interface ToldMessage {
    projectId: ObjectID;
    notificationFor: { incidentId: ObjectID };
    feedInfoInMarkdown: string;
    workspaceNotification: {
      sendWorkspaceNotification: boolean;
      onlyRecordChannels?: boolean;
      updateKinds?: Array<NotificationRuleUpdateKind>;
    };
  }

  function told(): Array<ToldMessage> {
    return ownChannelsTold.mock.calls.map(
      (call: Array<unknown>): ToldMessage => {
        return call[0] as ToldMessage;
      },
    );
  }

  function toldIncidents(): Array<string> {
    return told().map((message: ToldMessage): string => {
      return keyOf(message.notificationFor.incidentId);
    });
  }

  function toldAndArchived(): Array<string> {
    return events.filter((event: string): boolean => {
      return event.startsWith("told:") || event.startsWith("archived:");
    });
  }

  test("REGRESSION: an incident with a channel of its own is told there once when its episode acknowledges it - and only there", async () => {
    const withChannel: ObjectID = addIncident(5, CREATED, {
      numberWithPrefix: "INC-5",
      ownChannels: true,
    });
    const withoutChannel: ObjectID = addIncident(6, CREATED);

    const result: IncidentStatesChangeResult = await move(
      [withChannel, withoutChannel],
      ACKNOWLEDGED,
    );
    await result.followUp;

    expect(ownChannelsTold).toHaveBeenCalledTimes(1);
    expect(ownChannelsTold).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      notificationFor: { incidentId: withChannel },
      feedInfoInMarkdown: IncidentStateTimelineService.getStateChangeFeedText({
        stateEmoji: "👀",
        incidentNumberDisplay: "INC-5",
        incidentLink: linkOf(withChannel),
        stateName: "Acknowledged",
        rootCause: undefined,
      }).feedInfoInMarkdown,
      workspaceNotification: {
        sendWorkspaceNotification: true,
        // Never the channels and chats the incidents share.
        onlyRecordChannels: true,
        updateKinds: [NotificationRuleUpdateKind.StateChanges],
      },
    });

    // Not at Acknowledged: its channel stays.
    expect(channelsArchive).not.toHaveBeenCalled();
  });

  test("every incident with a channel of its own is told, each in its own message, never more than five at a time", async () => {
    const ids: Array<ObjectID> = [];

    for (let n: number = 1; n <= 12; n++) {
      ids.push(addIncident(n, CREATED, { ownChannels: n % 4 !== 0 }));
    }

    let inFlight: number = 0;
    let mostInFlight: number = 0;

    ownChannelsTold.mockImplementation((async (): Promise<void> => {
      inFlight += 1;
      mostInFlight = Math.max(mostInFlight, inFlight);
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 1);
      });
      inFlight -= 1;
    }) as never);

    const result: IncidentStatesChangeResult = await move(ids, ACKNOWLEDGED);
    await result.followUp;

    expect(toldIncidents()).toEqual(
      keysOf(
        ids.filter((_id: ObjectID, index: number): boolean => {
          return (index + 1) % 4 !== 0;
        }),
      ),
    );
    expect(mostInFlight).toBeLessThanOrEqual(5);
    expect(mostInFlight).toBeGreaterThan(1);
  });

  test("a move that resolves them is Resolved and reopened for the rules that choose their updates; one on from Resolved is a state change", async () => {
    const open: ObjectID = addIncident(1, ACKNOWLEDGED, { ownChannels: true });
    const resolved: ObjectID = addIncident(2, RESOLVED, { ownChannels: true });

    const result: IncidentStatesChangeResult = await move(
      [open, resolved],
      CLOSED,
    );
    await result.followUp;

    const kindsOf: Map<string, Array<NotificationRuleUpdateKind> | undefined> =
      new Map<string, Array<NotificationRuleUpdateKind> | undefined>(
        told().map(
          (
            message: ToldMessage,
          ): [string, Array<NotificationRuleUpdateKind> | undefined] => {
            return [
              keyOf(message.notificationFor.incidentId),
              message.workspaceNotification.updateKinds,
            ];
          },
        ),
      );

    expect(kindsOf.get(keyOf(open))).toEqual([
      NotificationRuleUpdateKind.ResolvedAndReopened,
    ]);
    expect(kindsOf.get(keyOf(resolved))).toEqual([
      NotificationRuleUpdateKind.StateChanges,
    ]);
    expect(told()[0]!.feedInfoInMarkdown.startsWith("✅")).toBe(true);
  });

  test("an incident that has moved on since - a monitor resolved it a moment later - is not told, nor archived", async () => {
    const movedOn: ObjectID = addIncident(1, CREATED, { ownChannels: true });
    const stillThere: ObjectID = addIncident(2, CREATED, { ownChannels: true });
    world.movedOn.set(keyOf(movedOn), stateIdOf(ACKNOWLEDGED));

    const result: IncidentStatesChangeResult = await move(
      [movedOn, stillThere],
      CLOSED,
    );
    await result.followUp;

    expect(toldAndArchived()).toEqual([
      `told:${keyOf(stillThere)}`,
      `archived:${keyOf(stillThere)}`,
    ]);

    // Where each is now is read for it, as OneUptime.
    expect(currentRead).toHaveBeenCalledWith({
      query: { _id: movedOn, projectId: PROJECT_ID },
      select: { currentIncidentStateId: true },
      props: { isRoot: true },
    });
  });

  test("an incident whose state cannot be read is not told, and the others are", async () => {
    const unreadable: ObjectID = addIncident(1, CREATED, { ownChannels: true });
    const readable: ObjectID = addIncident(2, CREATED, { ownChannels: true });
    world.unreadable.add(keyOf(unreadable));

    const result: IncidentStatesChangeResult = await move(
      [unreadable, readable],
      ACKNOWLEDGED,
    );
    await expect(result.followUp).resolves.toBeUndefined();

    expect(toldIncidents()).toEqual([keyOf(readable)]);
    expect(logger.error).toHaveBeenCalled();
  });

  test("a post that fails is logged: its channels are still archived at the last state, and the other incidents still told", async () => {
    const failing: ObjectID = addIncident(1, CREATED, { ownChannels: true });
    const other: ObjectID = addIncident(2, CREATED, { ownChannels: true });

    ownChannelsTold.mockImplementation((async (message: {
      notificationFor: { incidentId: ObjectID };
    }): Promise<void> => {
      events.push(`told:${keyOf(message.notificationFor.incidentId)}`);

      if (keyOf(message.notificationFor.incidentId) === keyOf(failing)) {
        throw new Error("Slack is down");
      }
    }) as never);

    const result: IncidentStatesChangeResult = await move(
      [failing, other],
      CLOSED,
    );
    await expect(result.followUp).resolves.toBeUndefined();

    expect(ownChannelsTold).toHaveBeenCalledTimes(2);
    expect(channelsArchive).toHaveBeenCalledTimes(2);
    expect(logger.error).toHaveBeenCalled();
  });

  test("an incident moved on its own is told by its own move, not here; one already there is not told at all", async () => {
    const alone: ObjectID = addIncident(1, null, { ownChannels: true });
    const there: ObjectID = addIncident(2, ACKNOWLEDGED, { ownChannels: true });
    const moved: ObjectID = addIncident(3, CREATED, { ownChannels: true });

    const result: IncidentStatesChangeResult = await move(
      [alone, there, moved],
      ACKNOWLEDGED,
    );
    await result.followUp;

    expect(aloneMove).toHaveBeenCalledTimes(1);
    expect(toldIncidents()).toEqual([keyOf(moved)]);
  });

  test("told before anything else follows the moves: a channel hears of the move as soon as it can", async () => {
    const id: ObjectID = addIncident(1, CREATED, { ownChannels: true });
    metricsRefresh.mockImplementation((async (): Promise<void> => {
      events.push("metrics");
    }) as never);

    const result: IncidentStatesChangeResult = await move([id], ACKNOWLEDGED);
    await result.followUp;

    expect(events.indexOf(`told:${keyOf(id)}`)).toBeGreaterThan(-1);
    expect(events.indexOf(`told:${keyOf(id)}`)).toBeLessThan(
      events.indexOf("metrics"),
    );
  });
});

/*
 * WHAT ONLY AN INCIDENT'S MOVE DOES (#12683): each incident moved together
 * gets it as its own move gives it (IncidentStateTimelineService
 * .onCreateSuccess) - afterwards, for the incidents it concerns, and never
 * failing the move.
 */
describe("what only an incident's move does", () => {
  const MONITOR_A: ObjectID = new ObjectID(
    "7c000000-0000-4000-a000-0000000000a1",
  );
  const MONITOR_B: ObjectID = new ObjectID(
    "7c000000-0000-4000-a000-0000000000b2",
  );

  test("REGRESSION: a move that resolves them gives back the monitors each holds, then records it holds none; one that holds none gives back nothing", async () => {
    const holding: ObjectID = addIncident(1, CREATED, {
      monitorIds: [MONITOR_A, MONITOR_B],
    });
    const recorded: ObjectID = addIncident(2, ACKNOWLEDGED, {
      monitorIds: [MONITOR_B],
      holdsMonitors: true,
    });
    const holdingNone: ObjectID = addIncident(3, CREATED, {
      monitorIds: [MONITOR_A],
      holdsMonitors: false,
    });
    const resolvedBefore: ObjectID = addIncident(4, RESOLVED, {
      monitorIds: [MONITOR_A],
    });

    const result: IncidentStatesChangeResult = await move(
      [holding, recorded, holdingNone, resolvedBefore],
      RESOLVED,
    );
    await result.followUp;

    // Each from the moment it was resolved, as its own resolve gives them back.
    expect(monitorsGivenBack).toHaveBeenCalledTimes(2);
    expect(monitorsGivenBack.mock.calls[0]![0]).toEqual(PROJECT_ID);
    expect(monitorsGivenBack.mock.calls[0]![2]).toEqual(NOW);
    expect(
      events.filter((event: string): boolean => {
        return event.startsWith("giveBack-monitors:");
      }),
    ).toEqual([
      `giveBack-monitors:${keyOf(MONITOR_A)},${keyOf(MONITOR_B)}`,
      `giveBack-monitors:${keyOf(MONITOR_B)}`,
    ]);

    // Then, in one statement, that those two hold none now.
    expect(
      events.filter((event: string): boolean => {
        return event.startsWith("holdsNone:");
      }),
    ).toEqual([`holdsNone:${keyOf(holding)},${keyOf(recorded)}`]);
    expect(incidentsUpdate).toHaveBeenCalledWith(
      expect.objectContaining({
        data: { holdsMonitors: false },
        props: { isRoot: true, ignoreHooks: true },
      }),
    );
    expect(holdsRecorded).not.toHaveBeenCalled();
  });

  test("an incident about no monitor holds none once resolved: no give-back, recorded with the others", async () => {
    const noMonitors: ObjectID = addIncident(1, CREATED);

    const result: IncidentStatesChangeResult = await move(
      [noMonitors],
      RESOLVED,
    );
    await result.followUp;

    expect(monitorsGivenBack).not.toHaveBeenCalled();
    expect(
      events.filter((event: string): boolean => {
        return event.startsWith("holdsNone:");
      }),
    ).toEqual([`holdsNone:${keyOf(noMonitors)}`]);
  });

  test("a move that resolves nothing gives back no monitor: into Acknowledged, or on from Resolved to Closed", async () => {
    const created: ObjectID = addIncident(1, CREATED, {
      monitorIds: [MONITOR_A],
    });

    const acknowledged: IncidentStatesChangeResult = await move(
      [created],
      ACKNOWLEDGED,
    );
    await acknowledged.followUp;

    const resolved: ObjectID = addIncident(2, RESOLVED, {
      monitorIds: [MONITOR_B],
    });

    const closed: IncidentStatesChangeResult = await move([resolved], CLOSED);
    await closed.followUp;

    expect(monitorsGivenBack).not.toHaveBeenCalled();
    expect(holdsRecorded).not.toHaveBeenCalled();
    expect(postmortemDrafted).not.toHaveBeenCalled();
  });

  test("the monitors are given back first: before the channels are told, and before anything else follows", async () => {
    const id: ObjectID = addIncident(1, CREATED, {
      ownChannels: true,
      monitorIds: [MONITOR_A],
    });
    metricsRefresh.mockImplementation((async (): Promise<void> => {
      events.push("metrics");
    }) as never);

    const result: IncidentStatesChangeResult = await move([id], RESOLVED);
    await result.followUp;

    const givenBack: number = events.indexOf(
      `giveBack-monitors:${keyOf(MONITOR_A)}`,
    );

    expect(givenBack).toBeGreaterThan(-1);
    expect(givenBack).toBeLessThan(events.indexOf(`told:${keyOf(id)}`));
    expect(givenBack).toBeLessThan(events.indexOf("metrics"));
  });

  test("a give-back that fails is logged: the other incidents' monitors are still given back, and what follows still runs", async () => {
    const failing: ObjectID = addIncident(1, CREATED, {
      monitorIds: [MONITOR_A],
    });
    const other: ObjectID = addIncident(2, CREATED, {
      monitorIds: [MONITOR_B],
    });

    monitorsGivenBack.mockImplementation((async (
      _projectId: ObjectID,
      monitors: Array<Monitor>,
    ): Promise<void> => {
      if (keyOf(monitors[0]!._id!) === keyOf(MONITOR_A)) {
        throw new Error("the monitor could not be read");
      }
    }) as never);

    const result: IncidentStatesChangeResult = await move(
      [failing, other],
      RESOLVED,
    );
    await expect(result.followUp).resolves.toBeUndefined();

    expect(monitorsGivenBack).toHaveBeenCalledTimes(2);
    // The one whose monitors were not given back still holds them.
    expect(
      events.filter((event: string): boolean => {
        return event.startsWith("holdsNone:");
      }),
    ).toEqual([`holdsNone:${keyOf(other)}`]);
    expect(slaTracked).toHaveBeenCalledTimes(2);
    expect(logger.error).toHaveBeenCalled();
  });

  test("each incident's linked alerts move with it, the entry counting them filed and posted to no channel", async () => {
    const created: ObjectID = addIncident(1, CREATED, {
      hasLinkedAlerts: true,
    });
    const acknowledged: ObjectID = addIncident(2, ACKNOWLEDGED, {
      hasLinkedAlerts: true,
    });

    const result: IncidentStatesChangeResult = await move(
      [created, acknowledged],
      RESOLVED,
    );
    await result.followUp;

    expect(linkedAlertsCascade).toHaveBeenCalledTimes(2);

    for (const incidentId of [created, acknowledged]) {
      expect(linkedAlertsCascade).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        incidentId: incidentId,
        incidentStateId: stateIdOf(RESOLVED),
        stateChangePosting: {
          sendWorkspaceNotification: false,
          updateKinds: [NotificationRuleUpdateKind.ResolvedAndReopened],
          /*
           * Nor are the channels the alerts' rules name told of them: each
           * incident's alerts would be told apart, one message an incident
           * (#12717).
           */
          tellAlertsSharedChannels: false,
        },
      });
    }
  });

  test("which incidents have linked alerts is read once for them all: one with none is not asked again", async () => {
    const linked: ObjectID = addIncident(1, CREATED, { hasLinkedAlerts: true });
    addIncident(2, CREATED);
    addIncident(3, CREATED);

    const result: IncidentStatesChangeResult = await move(
      [incidentIdOf(1), incidentIdOf(2), incidentIdOf(3)],
      ACKNOWLEDGED,
    );
    await result.followUp;

    expect(linksRead).toHaveBeenCalledTimes(1);
    expect(
      linkedAlertsCascade.mock.calls.map(
        (call: Array<{ incidentId: ObjectID }>): string => {
          return keyOf(call[0]!.incidentId);
        },
      ),
    ).toEqual([keyOf(linked)]);

    // Each one's SLA all the same.
    expect(slaTracked).toHaveBeenCalledTimes(3);
  });

  test("links that cannot be read: every incident is asked, as its own move asks", async () => {
    addIncidents(3, CREATED);
    linksRead.mockRejectedValue(new Error("connection reset") as never);

    const result: IncidentStatesChangeResult = await move(
      [incidentIdOf(1), incidentIdOf(2), incidentIdOf(3)],
      ACKNOWLEDGED,
    );
    await result.followUp;

    expect(linkedAlertsCascade).toHaveBeenCalledTimes(3);
  });

  test("more links than one read holds: every incident is asked, not only those the read found", async () => {
    const found: ObjectID = addIncident(1, CREATED, { hasLinkedAlerts: true });
    addIncident(2, CREATED);

    // A full read: there may be more links than it returned.
    linksRead.mockImplementation((async (): Promise<Array<IncidentAlert>> => {
      return Array.from({ length: LIMIT_PER_PROJECT }, (): IncidentAlert => {
        const link: IncidentAlert = new IncidentAlert();
        link.incidentId = found;
        return link;
      });
    }) as never);

    const result: IncidentStatesChangeResult = await move(
      [incidentIdOf(1), incidentIdOf(2)],
      ACKNOWLEDGED,
    );
    await result.followUp;

    expect(linkedAlertsCascade).toHaveBeenCalledTimes(2);
  });

  test("each incident's SLA follows its move: responded, resolved, from the moment it moved", async () => {
    const created: ObjectID = addIncident(1, CREATED);
    const resolved: ObjectID = addIncident(2, RESOLVED);

    const result: IncidentStatesChangeResult = await move(
      [created, resolved],
      CLOSED,
    );
    await result.followUp;

    expect(slaTracked).toHaveBeenCalledTimes(2);
    expect(slaTracked).toHaveBeenCalledWith({
      incidentId: created,
      projectId: PROJECT_ID,
      isAcknowledged: true,
      isResolved: true,
      stateChangedAt: NOW,
      previousStateWasResolved: false,
    });
    expect(slaTracked).toHaveBeenCalledWith({
      incidentId: resolved,
      projectId: PROJECT_ID,
      isAcknowledged: true,
      isResolved: true,
      stateChangedAt: NOW,
      previousStateWasResolved: true,
    });
  });

  test("which incidents have an SLA open is read once for them all: one with none has nothing to mark", async () => {
    const withSla: ObjectID = addIncident(1, CREATED);
    addIncident(2, CREATED, { hasOpenSla: false });
    addIncident(3, CREATED, { hasOpenSla: false });

    const result: IncidentStatesChangeResult = await move(
      [incidentIdOf(1), incidentIdOf(2), incidentIdOf(3)],
      RESOLVED,
    );
    await result.followUp;

    expect(openSlasRead).toHaveBeenCalledTimes(1);
    expect(
      slaTracked.mock.calls.map(
        (call: Array<{ incidentId: ObjectID }>): string => {
          return keyOf(call[0]!.incidentId);
        },
      ),
    ).toEqual([keyOf(withSla)]);
  });

  test("SLAs that cannot be read: each incident's SLA is tracked, as its own move tracks it", async () => {
    addIncident(1, CREATED, { hasOpenSla: false });
    addIncident(2, CREATED, { hasOpenSla: false });
    openSlasRead.mockRejectedValue(new Error("connection reset") as never);

    const result: IncidentStatesChangeResult = await move(
      [incidentIdOf(1), incidentIdOf(2)],
      ACKNOWLEDGED,
    );
    await result.followUp;

    expect(slaTracked).toHaveBeenCalledTimes(2);
  });

  test("OneUptime AI drafts the postmortem of each incident the move resolves, and only those", async () => {
    const created: ObjectID = addIncident(1, CREATED);
    const resolved: ObjectID = addIncident(2, RESOLVED);

    const result: IncidentStatesChangeResult = await move(
      [created, resolved],
      CLOSED,
    );
    await result.followUp;

    expect(postmortemDrafted).toHaveBeenCalledTimes(1);
    expect(postmortemDrafted).toHaveBeenCalledWith({
      incidentId: created,
      projectId: PROJECT_ID,
    });
  });

  test("a project that drafts no postmortem is asked once, and no incident's draft is asked for", async () => {
    addIncidents(3, CREATED);
    mayDraft.mockResolvedValue(false as never);

    const result: IncidentStatesChangeResult = await move(
      [incidentIdOf(1), incidentIdOf(2), incidentIdOf(3)],
      RESOLVED,
    );
    await result.followUp;

    expect(mayDraft).toHaveBeenCalledTimes(1);
    expect(mayDraft).toHaveBeenCalledWith(PROJECT_ID);
    expect(postmortemDrafted).not.toHaveBeenCalled();
  });

  test("whether the project drafts cannot be read: each incident's draft asks, as its own resolve's does", async () => {
    addIncidents(2, CREATED);
    mayDraft.mockRejectedValue(new Error("connection reset") as never);

    const result: IncidentStatesChangeResult = await move(
      [incidentIdOf(1), incidentIdOf(2)],
      RESOLVED,
    );
    await result.followUp;

    expect(postmortemDrafted).toHaveBeenCalledTimes(2);
  });

  test("a move that resolves nothing asks nothing of the drafts", async () => {
    addIncidents(2, CREATED);

    const result: IncidentStatesChangeResult = await move(
      [incidentIdOf(1), incidentIdOf(2)],
      ACKNOWLEDGED,
    );
    await result.followUp;

    expect(mayDraft).not.toHaveBeenCalled();
    expect(postmortemDrafted).not.toHaveBeenCalled();
  });

  test("an incident moved on its own gets all of it from its own move, not here", async () => {
    const alone: ObjectID = addIncident(1, null, {
      monitorIds: [MONITOR_A],
      hasLinkedAlerts: true,
    });
    const moved: ObjectID = addIncident(2, CREATED, {
      monitorIds: [MONITOR_B],
      hasLinkedAlerts: true,
    });

    const result: IncidentStatesChangeResult = await move(
      [alone, moved],
      RESOLVED,
    );
    await result.followUp;

    expect(aloneMove).toHaveBeenCalledTimes(1);
    expect(
      linkedAlertsCascade.mock.calls.map(
        (call: Array<{ incidentId: ObjectID }>): string => {
          return keyOf(call[0]!.incidentId);
        },
      ),
    ).toEqual([keyOf(moved)]);
    expect(slaTracked).toHaveBeenCalledTimes(1);
    expect(monitorsGivenBack).toHaveBeenCalledTimes(1);
  });

  test("no Incident Commander is assigned, and the move is credited to nobody: OneUptime moves them, as it always did", async () => {
    const id: ObjectID = addIncident(1, CREATED);

    const result: IncidentStatesChangeResult = await move([id], ACKNOWLEDGED);
    await result.followUp;

    expect(insertedRows[0]![0]!.createdByUserId).toBeUndefined();
    expect(feedItems[0]![0]).not.toHaveProperty("userId");
  });
});

/*
 * THE CHANNELS THAT HEAR OF THE INCIDENTS, BUT NOT OF WHAT MOVED THEM (#12717).
 *
 * #incidents - named by incident rules, by no episode rule - heard nothing
 * when an episode moved its incidents. Now, once the episode has moved them
 * all, it is told once: of one incident by that incident's own line, of several
 * in one message that names them.
 */
describe("the channels that hear of the incidents, but not of what moved them", () => {
  const EPISODE_ID: ObjectID = new ObjectID(
    "12717000-0000-4000-8000-0000000000e1",
  );
  const MOVED_WITH: IncidentsMovedWith = {
    notificationFor: { incidentEpisodeId: EPISODE_ID },
    displayName: "Episode #12",
    link: "https://oneuptime.test/episodes/12",
    postedAs: {
      updateKinds: [NotificationRuleUpdateKind.ResolvedAndReopened],
    },
  };

  interface SharedMessage {
    incident: IncidentMovedTogether;
    sayTogetherAs: string;
    notification: {
      projectId: ObjectID;
      notificationFor: { incidentId: ObjectID };
      feedInfoInMarkdown: string;
      workspaceNotification: {
        sendWorkspaceNotification: boolean;
        onlyRecordChannels?: boolean;
        updateKinds?: Array<NotificationRuleUpdateKind>;
      };
    };
  }

  interface TogetherCall {
    projectId: ObjectID;
    notifications: Array<SharedMessage>;
    getMarkdownOfMany: (notifications: Array<SharedMessage>) => string;
    sharedChannelsOnly?: boolean;
    exceptWhereHeard?: unknown;
    skipRecordsNotAnnounced?: boolean;
  }

  let hasSharedRules: jest.SpyInstance;
  let together: jest.SpyInstance;

  beforeEach(() => {
    hasSharedRules = jest
      .spyOn(
        WorkspaceNotificationRuleService,
        "hasRulesPostingToSharedChannels",
      )
      .mockResolvedValue(true as never);
    together = jest
      .spyOn(
        WorkspaceNotificationRuleService,
        "sendWorkspaceMarkdownNotificationsTogether",
      )
      .mockResolvedValue(undefined as never);
  });

  function movedIncident(
    n: number,
    from: IncidentState,
  ): IncidentMovedTogether {
    const id: ObjectID = incidentIdOf(n);

    return {
      incidentId: id,
      previousStateId: stateIdOf(from),
      numberDisplay: `INC-${n}`,
      link: linkOf(id),
    };
  }

  async function tell(
    incidents: Array<IncidentMovedTogether>,
    movedWith: IncidentsMovedWith = MOVED_WITH,
  ): Promise<void> {
    await IncidentStatesChange.tellSharedChannels({
      projectId: PROJECT_ID,
      incidentStateId: stateIdOf(RESOLVED),
      incidents: incidents,
      movedWith: movedWith,
    });
  }

  function sent(): TogetherCall {
    expect(together).toHaveBeenCalledTimes(1);
    return together.mock.calls[0]![0] as TogetherCall;
  }

  test("the moves' result names the incidents moved together, as what is said of their move names them", async () => {
    const first: ObjectID = addIncident(5, CREATED, {
      numberWithPrefix: "INC-5",
    });
    const second: ObjectID = addIncident(6, ACKNOWLEDGED, {
      numberWithPrefix: "INC-6",
    });
    // No open row: moved on its own, and not named here.
    const alone: ObjectID = addIncident(7, null);

    const result: IncidentStatesChangeResult = await move(
      [first, second, alone],
      RESOLVED,
    );
    await result.followUp;

    expect(result.movedIncidents).toEqual([
      {
        incidentId: first,
        previousStateId: stateIdOf(CREATED),
        numberDisplay: "INC-5",
        link: linkOf(first),
      },
      {
        incidentId: second,
        previousStateId: stateIdOf(ACKNOWLEDGED),
        numberDisplay: "INC-6",
        link: linkOf(second),
      },
    ]);
  });

  test("REGRESSION: told in the channels their rules name, each by its own line - not where the episode's post goes", async () => {
    const incidents: Array<IncidentMovedTogether> = [
      movedIncident(1, ACKNOWLEDGED),
      movedIncident(2, CREATED),
    ];

    await tell(incidents);

    expect(hasSharedRules).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      eventType: NotificationRuleEventType.Incident,
    });

    const call: TogetherCall = sent();
    expect(call.projectId).toEqual(PROJECT_ID);
    // Only the channels and chats their rules name: their own are told apart.
    expect(call.sharedChannelsOnly).toBe(true);
    // Not where the episode's own post, which counts them, goes.
    expect(call.exceptWhereHeard).toEqual({
      notificationFor: { incidentEpisodeId: EPISODE_ID },
      updateKinds: [NotificationRuleUpdateKind.ResolvedAndReopened],
    });
    // Of none whose Created message is not out yet.
    expect(call.skipRecordsNotAnnounced).toBe(true);

    // Each by its own line, as its own move posts it, and the update it is.
    expect(
      call.notifications.map((message: SharedMessage): unknown => {
        return message.notification;
      }),
    ).toEqual(
      incidents.map((incident: IncidentMovedTogether): unknown => {
        return {
          projectId: PROJECT_ID,
          notificationFor: { incidentId: incident.incidentId },
          feedInfoInMarkdown:
            IncidentStateTimelineService.getStateChangeFeedText({
              stateEmoji: "✅",
              incidentNumberDisplay: incident.numberDisplay,
              incidentLink: incident.link,
              stateName: "Resolved",
              rootCause: undefined,
            }).feedInfoInMarkdown,
          workspaceNotification: {
            sendWorkspaceNotification: true,
            updateKinds: [NotificationRuleUpdateKind.ResolvedAndReopened],
          },
        };
      }),
    );

    // All said together: a channel that hears of both is sent one message.
    expect(
      new Set(
        call.notifications.map((message: SharedMessage): string => {
          return message.sayTogetherAs;
        }),
      ).size,
    ).toBe(1);
    expect(call.getMarkdownOfMany(call.notifications)).toBe(
      IncidentStatesChange.getMarkdownOfMany({
        stateEmoji: "✅",
        stateName: "Resolved",
        incidents: incidents,
        movedWith: MOVED_WITH,
      }),
    );
  });

  test("a change that was not posted - the episode's first state - leaves no channel out", async () => {
    await tell([movedIncident(1, ACKNOWLEDGED)], {
      ...MOVED_WITH,
      postedAs: null,
    });

    expect(sent().exceptWhereHeard).toBeUndefined();
  });

  test("a project whose incident rules post to no existing channel or chat: nothing is read or sent", async () => {
    hasSharedRules.mockResolvedValue(false as never);
    statesRead.mockClear();
    stateRead.mockClear();

    await tell([movedIncident(1, ACKNOWLEDGED)]);

    expect(together).not.toHaveBeenCalled();
    expect(statesRead).not.toHaveBeenCalled();
    expect(stateRead).not.toHaveBeenCalled();
  });

  test("none moved together: nothing is even asked", async () => {
    await tell([]);

    expect(hasSharedRules).not.toHaveBeenCalled();
    expect(together).not.toHaveBeenCalled();
  });

  test("never throws: what cannot be told is logged", async () => {
    together.mockRejectedValue(new Error("Slack is down") as never);

    await expect(
      tell([movedIncident(1, ACKNOWLEDGED)]),
    ).resolves.toBeUndefined();

    expect(logger.error).toHaveBeenCalled();
  });
});

describe("IncidentStatesChange.getMarkdownOfMany", () => {
  function many(count: number): Array<IncidentMovedTogether> {
    return Array.from(
      { length: count },
      (_value: unknown, index: number): IncidentMovedTogether => {
        const id: ObjectID = incidentIdOf(index + 1);

        return {
          incidentId: id,
          previousStateId: stateIdOf(ACKNOWLEDGED),
          numberDisplay: `INC-${index + 1}`,
          link: linkOf(id),
        };
      },
    );
  }

  const WITH: { displayName: string; link: string } = {
    displayName: "Episode #12",
    link: "https://oneuptime.test/episodes/12",
  };

  test("names each by its number - never its title - with what moved them", () => {
    const markdown: string = IncidentStatesChange.getMarkdownOfMany({
      stateEmoji: "✅",
      stateName: "Resolved",
      incidents: many(2),
      movedWith: WITH,
    });

    expect(markdown).toBe(
      `✅ Changed the State of **2 Incidents** to **Resolved** with **[Episode #12](https://oneuptime.test/episodes/12)**:\n- [Incident INC-1](${linkOf(incidentIdOf(1))})\n- [Incident INC-2](${linkOf(incidentIdOf(2))})`,
    );
  });

  test("one is one incident", () => {
    expect(
      IncidentStatesChange.getMarkdownOfMany({
        stateEmoji: "👀",
        stateName: "Acknowledged",
        incidents: many(1),
        movedWith: WITH,
      }),
    ).toContain("**1 Incident** to **Acknowledged**");
  });

  test("names the first INCIDENTS_NAMED and counts the rest", () => {
    const markdown: string = IncidentStatesChange.getMarkdownOfMany({
      stateEmoji: "✅",
      stateName: "Resolved",
      incidents: many(1000),
      movedWith: WITH,
    });

    expect(IncidentStatesChange.INCIDENTS_NAMED).toBe(20);
    expect(markdown).toContain("**1000 Incidents**");
    expect(markdown.match(/^- \[/gm)).toHaveLength(20);
    expect(markdown).toContain("[Incident INC-20]");
    expect(markdown).not.toContain("[Incident INC-21]");
    expect(markdown.endsWith("_And 980 more._")).toBe(true);
  });

  test("a state named with Markdown is said as text", () => {
    expect(
      IncidentStatesChange.getMarkdownOfMany({
        stateEmoji: "➡️",
        stateName: "Investigating *now*",
        incidents: many(1),
        movedWith: WITH,
      }),
    ).toContain("to **Investigating \\*now\\***");
  });
});

/*
 * THE ALERTS LINKED TO THE INCIDENTS AN EPISODE MOVED (#12738).
 *
 * Each incident the episode moved moves its linked alerts on its own, and
 * tells none of the channels the alerts' rules name: one message an
 * incident would be the flood again. The moves hand back what each took,
 * and the channels are told once of every incident's alerts.
 */
describe("the alerts linked to the incidents an episode moved", () => {
  const EPISODE_ID: ObjectID = new ObjectID(
    "12738000-0000-4000-8000-0000000000e1",
  );
  const ALERT_RESOLVED: string = "12738000-0000-4000-8000-0000000000a3";
  const ALERT_ACKNOWLEDGED: string = "12738000-0000-4000-8000-0000000000a2";

  // The episode's own post counts its incidents, not their alerts.
  const MOVED_WITH: AlertsMovedWith = {
    notificationFor: { incidentEpisodeId: EPISODE_ID },
    displayName: "Episode #12",
    link: "https://oneuptime.test/incident-episodes/12",
    postedAs: null,
  };

  interface AlertsTold {
    projectId: ObjectID;
    alertStateId: ObjectID;
    alerts: Array<AlertMovedTogether>;
    movedWith: AlertsMovedWith;
  }

  let alertsTold: jest.SpyInstance;

  beforeEach(() => {
    alertsTold = jest
      .spyOn(AlertStatesChange, "tellSharedChannels")
      .mockResolvedValue(undefined as never);
  });

  function alertIdOf(n: number): ObjectID {
    return new ObjectID(
      `12738000-0000-4000-9000-${String(n).padStart(12, "0")}`,
    );
  }

  // What one incident's linked alerts cascade took into one state.
  function linkedMoved(
    stateId: string,
    alertNumbers: Array<number>,
  ): LinkedAlertsMoved {
    const state: AlertState = new AlertState();
    state._id = stateId;
    state.name = stateId === ALERT_RESOLVED ? "Resolved" : "Acknowledged";

    return {
      alertState: state,
      isResolving: stateId === ALERT_RESOLVED,
      moved: alertNumbers.length,
      together: alertNumbers.map((n: number): AlertMovedTogether => {
        return {
          alertId: alertIdOf(n),
          previousStateId: new ObjectID(ALERT_ACKNOWLEDGED),
          numberDisplay: `ALR-${n}`,
          link: `https://oneuptime.test/alerts/${n}`,
        };
      }),
    };
  }

  function told(): Array<AlertsTold> {
    return alertsTold.mock.calls.map((call: Array<unknown>): AlertsTold => {
      return call[0] as AlertsTold;
    });
  }

  function alertNumbersOf(entry: AlertsTold): Array<string> {
    return entry.alerts.map((alert: AlertMovedTogether): string => {
      return alert.numberDisplay;
    });
  }

  async function tell(linked: Array<LinkedAlertsMoved>): Promise<void> {
    await IncidentStatesChange.tellLinkedAlertsSharedChannels({
      projectId: PROJECT_ID,
      linkedAlertsMoved: linked,
      movedWith: MOVED_WITH,
    });
  }

  test("the moves hand back what each incident's linked alerts cascade took, once every incident's has run", async () => {
    const first: ObjectID = addIncident(1, CREATED, { hasLinkedAlerts: true });
    const second: ObjectID = addIncident(2, CREATED, {
      hasLinkedAlerts: true,
    });
    // No alert linked to it: not asked.
    addIncident(3, CREATED);

    linkedAlertsCascade.mockImplementation((async (args: {
      incidentId: ObjectID;
    }): Promise<Array<LinkedAlertsMoved>> => {
      return keyOf(args.incidentId) === keyOf(first)
        ? [linkedMoved(ALERT_RESOLVED, [1, 2])]
        : [linkedMoved(ALERT_RESOLVED, [3])];
    }) as never);

    const result: IncidentStatesChangeResult = await move(
      [first, second, incidentIdOf(3)],
      RESOLVED,
    );
    const linked: Array<LinkedAlertsMoved> = await result.linkedAlertsMoved;
    await result.followUp;

    expect(linkedAlertsCascade).toHaveBeenCalledTimes(2);
    expect(
      linked
        .flatMap((entry: LinkedAlertsMoved): Array<string> => {
          return entry.together.map((alert: AlertMovedTogether): string => {
            return alert.numberDisplay;
          });
        })
        .sort(),
    ).toEqual(["ALR-1", "ALR-2", "ALR-3"]);

    // Told nothing here: the episode tells them, once for every incident.
    expect(alertsTold).not.toHaveBeenCalled();
  });

  test("no linked alert moved: none handed back", async () => {
    addIncidents(2, CREATED);

    const result: IncidentStatesChangeResult = await move(
      [incidentIdOf(1), incidentIdOf(2)],
      RESOLVED,
    );

    await expect(result.linkedAlertsMoved).resolves.toEqual([]);
  });

  test("ACCEPTANCE: 1,000 alerts linked to 50 incidents an episode resolved are told once, not once an incident", async () => {
    const linked: Array<LinkedAlertsMoved> = Array.from(
      { length: 50 },
      (_incident: unknown, incident: number): LinkedAlertsMoved => {
        return linkedMoved(
          ALERT_RESOLVED,
          Array.from(
            { length: 20 },
            (_alert: unknown, alert: number): number => {
              return incident * 20 + alert + 1;
            },
          ),
        );
      },
    );

    await tell(linked);

    expect(told()).toHaveLength(1);
    expect(told()[0]!.projectId).toEqual(PROJECT_ID);
    expect(told()[0]!.alertStateId.toString()).toBe(ALERT_RESOLVED);
    expect(told()[0]!.alerts).toHaveLength(1000);
    expect(told()[0]!.movedWith).toEqual(MOVED_WITH);
  });

  test("the alerts each state took are told apart: resolved, and acknowledged for those another open incident holds", async () => {
    await tell([
      linkedMoved(ALERT_RESOLVED, [1, 2]),
      linkedMoved(ALERT_ACKNOWLEDGED, [3]),
      linkedMoved(ALERT_RESOLVED, [4]),
    ]);

    expect(
      told().map((entry: AlertsTold): string => {
        return entry.alertStateId.toString();
      }),
    ).toEqual([ALERT_RESOLVED, ALERT_ACKNOWLEDGED]);
    expect(alertNumbersOf(told()[0]!)).toEqual(["ALR-1", "ALR-2", "ALR-4"]);
    expect(alertNumbersOf(told()[1]!)).toEqual(["ALR-3"]);
  });

  test("an alert linked to two of the incidents is named once", async () => {
    await tell([
      linkedMoved(ALERT_RESOLVED, [1, 2]),
      linkedMoved(ALERT_RESOLVED, [2, 3]),
    ]);

    expect(alertNumbersOf(told()[0]!)).toEqual(["ALR-1", "ALR-2", "ALR-3"]);
  });

  test("none moved together - moved on their own, or none at all: nothing is told", async () => {
    await tell([]);
    await tell([linkedMoved(ALERT_RESOLVED, [])]);

    expect(alertsTold).not.toHaveBeenCalled();
  });
});
