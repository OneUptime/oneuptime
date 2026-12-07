import Alert from "../../../../Models/DatabaseModels/Alert";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import AlertState from "../../../../Models/DatabaseModels/AlertState";
import AlertStateTimeline from "../../../../Models/DatabaseModels/AlertStateTimeline";
import FormSubmission from "../../../../Models/DatabaseModels/FormSubmission";
import WorkspaceLiveMessage from "../../../../Models/DatabaseModels/WorkspaceLiveMessage";
import { SemaphoreMutex } from "../../../../Server/Infrastructure/Semaphore";
import AIRunService from "../../../../Server/Services/AIRunService";
import AlertFeedService, {
  AlertStateChangeFeedItem,
} from "../../../../Server/Services/AlertFeedService";
import AlertMeasurementValueService from "../../../../Server/Services/AlertMeasurementValueService";
import AlertService from "../../../../Server/Services/AlertService";
import AlertStateService from "../../../../Server/Services/AlertStateService";
import AlertStateTimelineService from "../../../../Server/Services/AlertStateTimelineService";
import FormSubmissionService from "../../../../Server/Services/FormSubmissionService";
import WorkspaceLiveMessageService from "../../../../Server/Services/WorkspaceLiveMessageService";
import WorkspaceNotificationRuleService from "../../../../Server/Services/WorkspaceNotificationRuleService";
import InvestigationGrader from "../../../../Server/Utils/AI/SRE/InvestigationGrader";
import AlertStatesChange, {
  AlertMovedTogether,
  AlertsMovedWith,
  AlertStatesChangeResult,
} from "../../../../Server/Utils/Alert/AlertStatesChange";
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
import OneUptimeDate from "../../../../Types/Date";
import BadDataException from "../../../../Types/Exception/BadDataException";
import FormTargetType from "../../../../Types/Form/FormTargetType";
import ObjectID from "../../../../Types/ObjectID";
import NotificationRuleEventType from "../../../../Types/Workspace/NotificationRules/EventType";
import { NotificationRuleUpdateKind } from "../../../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import NotificationRuleWorkspaceChannel from "../../../../Types/Workspace/NotificationRules/NotificationRuleWorkspaceChannel";
import { WorkspaceLiveMessageAnnouncementRecordType } from "../../../../Types/Workspace/WorkspaceLiveMessageKey";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { FindOperator } from "typeorm";

// Every failure below is deliberate; @CaptureSpan logs each one's stack.
jest.mock("../../../../Server/Utils/Logger");

/*
 * ALERTS MOVED INTO ONE STATE TOGETHER, BY ONEUPTIME (AlertStatesChange,
 * issue #12329): an episode's state change carried over to its alerts, an
 * incident's to the alerts linked to it.
 *
 * Resolving an episode of 1,000 alerts moved each alert on its own: some
 * twenty statements, a lock and a post to Slack and Microsoft Teams each.
 * Here the reads and writes are answered as the database and Valkey would
 * answer them, and each test pins what was asked:
 *
 *   - a chunk of alerts is one read of their open timeline rows, one INSERT
 *     of their new rows, one UPDATE ending the rows before them, one UPDATE
 *     of their current state (whose hooks run) and one INSERT of their feed
 *     entries, posted to no channel they share - 500 alerts at a time, so
 *     1,200 alerts are three of each, not 1,200;
 *   - each alert's own lock, the one a person's change of its state takes,
 *     in the order of the alerts' ids, all given back before any alert is
 *     moved on its own;
 *   - the one state move rule: an alert in that state already, or past it,
 *     is left where it is;
 *   - an alert whose timeline is not as a move expects, or that has state
 *     changes waiting to be posted in its line, is moved on its own, as it
 *     always was;
 *   - a chunk that fails is logged and the next one goes on;
 *   - what follows each move - its own channels told of it, and archived at
 *     its last state (#12682), its metrics, its Slack or Microsoft Teams
 *     card, the people following its form request, OneUptime AI's grading -
 *     runs afterwards, only for the alerts it concerns, and never fails the
 *     move.
 *
 * The Postgres regression test (EpisodeStateCascadePostgres) counts the
 * statements against a real database.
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
}): AlertState {
  const state: AlertState = new AlertState();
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

const CREATED: AlertState = stateOf({
  index: 1,
  name: "Created",
  color: "#ef4444",
  isCreatedState: true,
});
const ACKNOWLEDGED: AlertState = stateOf({
  index: 2,
  name: "Acknowledged",
  color: "#f59e0b",
  isAcknowledgedState: true,
});
const RESOLVED: AlertState = stateOf({
  index: 3,
  name: "Resolved",
  color: "#10b981",
  isResolvedState: true,
});
// A state of the project's own after Resolved: resolved too, and the last.
const CLOSED: AlertState = stateOf({
  index: 4,
  name: "Closed",
  color: "#6b7280",
});
const STATES: Array<AlertState> = [CREATED, ACKNOWLEDGED, RESOLVED, CLOSED];

// A state the project's list does not hold.
const UNLISTED_STATE_ID: ObjectID = new ObjectID(
  "7c000000-0000-4000-8000-0000000000af",
);

// An open row of an alert's state timeline, as the database holds it.
interface OpenRow {
  id: ObjectID;
  stateId: ObjectID | null;
  startsAt: Date | null;
}

interface WorldAlert {
  id: ObjectID;
  openRows: Array<OpenRow>;
  numberWithPrefix: string | null;
  ownChannels: boolean;
  // State changes waiting to be posted in its line (RecordStateChangeFollowUp).
  waiting: boolean;
}

interface World {
  alerts: Map<string, WorldAlert>;
  // Alerts with a Slack or Microsoft Teams message showing their card.
  withCards: Set<string>;
  // The alert each form submission created, one entry per submission.
  formSubmissionsOf: Array<ObjectID>;
  // Alerts OneUptime AI investigated, its investigation completed.
  investigated: Set<string>;
  // Each alert's current state, as the UPDATE of their current state wrote it.
  currentStates: Map<string, ObjectID>;
  // Alerts moved on to another state since, by a change of their own.
  movedOn: Map<string, ObjectID>;
  // Alerts whose current state cannot be read.
  unreadable: Set<string>;
}

let world: World;
let nextRow: number;

// Every write and lock, in the order they happened.
let events: Array<string>;
let insertedRows: Array<Array<AlertStateTimeline>>;
let feedItems: Array<Array<AlertStateChangeFeedItem>>;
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
let alertsUpdate: jest.SpyInstance;
let alertsRead: jest.SpyInstance;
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

function keyOf(id: ObjectID | string): string {
  return id.toString().toLowerCase();
}

function alertIdOf(n: number): ObjectID {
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

function linkOf(alertId: ObjectID): string {
  return `https://oneuptime.test/dashboard/${PROJECT_ID.toString()}/alerts/${alertId.toString()}`;
}

/*
 * An alert in `state`: one open row of its timeline, started before now -
 * unless `rows` says otherwise.
 */
function addAlert(
  n: number,
  state: AlertState | null,
  options?: {
    rows?: Array<{ stateId: ObjectID | null; startsAt: Date | null }>;
    numberWithPrefix?: string | null;
    ownChannels?: boolean;
    waiting?: boolean;
  },
): ObjectID {
  const id: ObjectID = alertIdOf(n);

  const rows: Array<{ stateId: ObjectID | null; startsAt: Date | null }> =
    options?.rows ||
    (state ? [{ stateId: new ObjectID(state._id!), startsAt: EARLIER }] : []);

  world.alerts.set(keyOf(id), {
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
  });

  return id;
}

function addAlerts(
  count: number,
  state: AlertState,
  from: number = 1,
): Array<ObjectID> {
  const ids: Array<ObjectID> = [];

  for (let n: number = from; n < from + count; n++) {
    ids.push(addAlert(n, state));
  }

  return ids;
}

function openRowOf(alertId: ObjectID): OpenRow {
  return world.alerts.get(keyOf(alertId))!.openRows[0]!;
}

function stateIdOf(state: AlertState): ObjectID {
  return new ObjectID(state._id!);
}

async function move(
  alertIds: Array<ObjectID>,
  state: AlertState | ObjectID,
): Promise<AlertStatesChangeResult> {
  const result: AlertStatesChangeResult = await AlertStatesChange.change({
    projectId: PROJECT_ID,
    alertStateId: state instanceof ObjectID ? state : stateIdOf(state),
    alertIds: alertIds,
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
    alerts: new Map<string, WorldAlert>(),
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
    .spyOn(AlertStateService, "getAllAlertStatesHaving")
    .mockResolvedValue(STATES as never);

  stateRead = jest
    .spyOn(AlertStateService, "findOneBy")
    .mockImplementation((async (args: {
      query: { _id: ObjectID };
    }): Promise<AlertState | null> => {
      return (
        STATES.find((state: AlertState): boolean => {
          return keyOf(state._id!) === keyOf(args.query._id);
        }) || null
      );
    }) as never);

  timelineRead = jest
    .spyOn(AlertStateTimelineService, "findBy")
    .mockImplementation((async (args: {
      query: { alertId: unknown; endsAt: unknown };
    }): Promise<Array<AlertStateTimeline>> => {
      expect(sqlOf(args.query.endsAt, '"endsAt"')).toContain("IS NULL");

      const named: Set<string> = idsIn(args.query.alertId);
      const rows: Array<AlertStateTimeline> = [];

      for (const alert of world.alerts.values()) {
        if (!named.has(keyOf(alert.id))) {
          continue;
        }

        for (const open of alert.openRows) {
          const row: AlertStateTimeline = new AlertStateTimeline();
          row._id = open.id.toString();
          row.alertId = alert.id;
          if (open.stateId) {
            row.alertStateId = open.stateId;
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
            return Boolean(world.alerts.get(keyOf(id))?.waiting);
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
      logAttributes: { alertId?: string },
    ): Promise<void> => {
      events.push(`giveBack:${keyOf(logAttributes.alertId || "")}`);
    }) as never);

  rowsInsert = jest
    .spyOn(AlertStateTimelineService, "createRowsOfStatesChange")
    .mockImplementation((async (
      rows: Array<AlertStateTimeline>,
    ): Promise<Array<AlertStateTimeline>> => {
      insertedRows.push(rows);
      events.push("insert");

      if (failingInserts.has(insertedRows.length)) {
        throw new Error("connection reset");
      }

      return rows;
    }) as never);

  rowsClose = jest
    .spyOn(AlertStateTimelineService, "updateBy")
    .mockImplementation((async (): Promise<number> => {
      events.push("close");
      return 0;
    }) as never);

  alertsUpdate = jest
    .spyOn(AlertService, "updateBy")
    .mockImplementation((async (args: {
      query: { _id: unknown };
      data: { currentAlertStateId: ObjectID };
    }): Promise<number> => {
      events.push("current");

      for (const key of idsIn(args.query._id)) {
        world.currentStates.set(key, args.data.currentAlertStateId);
      }

      return 0;
    }) as never);

  // Where an alert is now, read before its own channels are told.
  currentRead = jest
    .spyOn(AlertService, "findOneBy")
    .mockImplementation((async (args: {
      query: { _id: ObjectID };
    }): Promise<Alert | null> => {
      const key: string = keyOf(args.query._id);

      if (world.unreadable.has(key)) {
        throw new Error("connection reset");
      }

      const alert: Alert = new Alert();
      alert._id = args.query._id.toString();

      const current: ObjectID | undefined =
        world.movedOn.get(key) || world.currentStates.get(key);

      if (current) {
        alert.currentAlertStateId = current;
      }

      return alert;
    }) as never);

  ownChannelsTold = jest
    .spyOn(
      WorkspaceNotificationRuleService,
      "sendWorkspaceMarkdownNotification",
    )
    .mockImplementation((async (message: {
      notificationFor: { alertId: ObjectID };
    }): Promise<void> => {
      events.push(`told:${keyOf(message.notificationFor.alertId)}`);
    }) as never);

  alertsRead = jest
    .spyOn(AlertService, "findBy")
    .mockImplementation((async (args: {
      query: { _id: unknown };
    }): Promise<Array<Alert>> => {
      const named: Set<string> = idsIn(args.query._id);

      return Array.from(world.alerts.values())
        .filter((alert: WorldAlert): boolean => {
          return named.has(keyOf(alert.id));
        })
        .map((worldAlert: WorldAlert): Alert => {
          const alert: Alert = new Alert();
          alert._id = worldAlert.id.toString();
          alert.alertNumber = Number(worldAlert.id.toString().slice(-6));
          if (worldAlert.numberWithPrefix) {
            alert.alertNumberWithPrefix = worldAlert.numberWithPrefix;
          }
          alert.postUpdatesToWorkspaceChannels = worldAlert.ownChannels
            ? ([
                { id: "C1", name: "alert-channel", notificationRuleId: "r1" },
              ] as unknown as Array<NotificationRuleWorkspaceChannel>)
            : [];
          return alert;
        });
    }) as never);

  jest
    .spyOn(AlertService, "getAlertLinkInDashboard")
    .mockImplementation((async (
      _projectId: ObjectID,
      alertId: ObjectID,
    ): Promise<URL> => {
      return URL.fromString(linkOf(alertId));
    }) as never);

  aloneMove = jest
    .spyOn(AlertService, "changeAlertState")
    .mockImplementation((async (data: { alertId: ObjectID }): Promise<void> => {
      events.push(`alone:${keyOf(data.alertId)}`);

      if (failingAloneMoves.has(keyOf(data.alertId))) {
        throw new Error("refused");
      }
    }) as never);

  feedInsert = jest
    .spyOn(AlertFeedService, "createStateChangeFeedItems")
    .mockImplementation((async (
      items: Array<AlertStateChangeFeedItem>,
    ): Promise<void> => {
      feedItems.push(items);
      events.push("feed");
    }) as never);

  feedPost = jest
    .spyOn(AlertFeedService, "createAlertFeedItem")
    .mockResolvedValue(undefined as never);

  clocks = jest
    .spyOn(OnCallAcknowledgementTimeout, "onRecordsStateChanged")
    .mockImplementation((async (): Promise<void> => {
      events.push("clocks");
    }) as never);

  metricsRefresh = jest
    .spyOn(AlertService, "refreshAlertMetrics")
    .mockResolvedValue(undefined as never);

  measurementsRecompute = jest
    .spyOn(AlertMeasurementValueService, "recomputeForAlert")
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
            WorkspaceLiveMessageAnnouncementRecordType.Alert,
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
      query: { alertId: unknown };
    }): Promise<Array<FormSubmission>> => {
      const asked: Set<string> = idsIn(args.query.alertId);

      return world.formSubmissionsOf
        .filter((alertId: ObjectID): boolean => {
          return asked.has(keyOf(alertId));
        })
        .map((alertId: ObjectID): FormSubmission => {
          const submission: FormSubmission = new FormSubmission();
          submission.alertId = alertId;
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
      query: { triggeredByAlertId: unknown };
    }): Promise<Array<AIRun>> => {
      const asked: Set<string> = idsIn(args.query.triggeredByAlertId);

      return Array.from(world.investigated)
        .filter((key: string): boolean => {
          return asked.has(key);
        })
        .map((key: string): AIRun => {
          const run: AIRun = new AIRun();
          run.triggeredByAlertId = new ObjectID(key);
          return run;
        });
    }) as never);

  investigationGrade = jest
    .spyOn(InvestigationGrader, "gradeInvestigationOnResolve")
    .mockResolvedValue(undefined as never);

  channelsArchive = jest
    .spyOn(WorkspaceNotificationRuleService, "archiveWorkspaceChannels")
    .mockImplementation((async (data: {
      notificationFor: { alertId: ObjectID };
    }): Promise<void> => {
      events.push(`archived:${keyOf(data.notificationFor.alertId)}`);
    }) as never);
});

afterEach(async () => {
  await Promise.all(followUps);
  jest.restoreAllMocks();
});

describe("alerts moved together", () => {
  test("a chunk is one read of their open rows, one INSERT of their new rows, one UPDATE ending the rows before, one UPDATE of their current state", async () => {
    const ids: Array<ObjectID> = addAlerts(3, CREATED);

    const result: AlertStatesChangeResult = await move(ids, ACKNOWLEDGED);

    expect(keysOf(result.movedAlertIds)).toEqual(keysOf(ids));
    expect(result.movedAloneAlertIds).toEqual([]);
    expect(result.failedAlertIds).toEqual([]);

    // Their open rows, read once, as OneUptime.
    expect(timelineRead).toHaveBeenCalledTimes(1);
    const read: {
      query: { projectId: ObjectID; alertId: unknown };
      props: { isRoot?: boolean };
    } = timelineRead.mock.calls[0][0];
    expect(read.query.projectId).toEqual(PROJECT_ID);
    expect(Array.from(idsIn(read.query.alertId))).toEqual(keysOf(ids));
    expect(read.props.isRoot).toBe(true);

    // In the order one alert's move writes them, then its feed and clocks.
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
    const ids: Array<ObjectID> = addAlerts(2, CREATED);

    await move(ids, RESOLVED);

    expect(insertedRows).toHaveLength(1);
    expect(insertedRows[0]).toHaveLength(2);

    insertedRows[0]!.forEach((row: AlertStateTimeline, index: number) => {
      expect(row.projectId).toEqual(PROJECT_ID);
      expect(keyOf(row.alertId!)).toBe(keyOf(ids[index]!));
      expect(keyOf(row.alertStateId!)).toBe(keyOf(RESOLVED._id!));
      expect(row.startsAt).toEqual(NOW);
      expect(row.endsAt).toBeUndefined();
      expect(row.isOwnerNotified).toBe(true);
      expect(row.rootCause).toBe(CAUSE);
      expect(row.createdByUserId).toBeUndefined();
    });
  });

  test("the rows before them end where the new ones start, only while still open, without hooks", async () => {
    const ids: Array<ObjectID> = addAlerts(2, ACKNOWLEDGED);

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

  test("their current state is one UPDATE whose hooks run, as for one alert's move", async () => {
    const ids: Array<ObjectID> = addAlerts(2, CREATED);

    await move(ids, ACKNOWLEDGED);

    expect(alertsUpdate).toHaveBeenCalledTimes(1);
    const write: {
      query: { _id: unknown; projectId: ObjectID };
      data: { currentAlertStateId: ObjectID };
      limit: number;
      props: { isRoot?: boolean; ignoreHooks?: boolean };
    } = alertsUpdate.mock.calls[0][0];

    expect(Array.from(idsIn(write.query._id))).toEqual(keysOf(ids));
    expect(write.query.projectId).toEqual(PROJECT_ID);
    expect(keyOf(write.data.currentAlertStateId)).toBe(
      keyOf(ACKNOWLEDGED._id!),
    );
    expect(write.limit).toBe(2);
    // The audit log, workflows, open dashboards and the monitors that raised them.
    expect(write.props).toEqual({ isRoot: true });
  });

  test("1,200 alerts are moved 500 at a time: three of each statement, not 1,200, and the states read once", async () => {
    const ids: Array<ObjectID> = addAlerts(1200, CREATED);

    const result: AlertStatesChangeResult = await move(ids, RESOLVED);

    expect(AlertStatesChange.CHUNK_SIZE).toBe(500);
    expect(result.movedAlertIds).toHaveLength(1200);
    expect(keysOf(result.movedAlertIds)).toEqual(keysOf(ids));

    expect(statesRead).toHaveBeenCalledTimes(1);
    expect(stateRead).toHaveBeenCalledTimes(1);
    expect(timelineRead).toHaveBeenCalledTimes(3);
    expect(waitingRead).toHaveBeenCalledTimes(3);
    expect(
      insertedRows.map((rows: Array<AlertStateTimeline>): number => {
        return rows.length;
      }),
    ).toEqual([500, 500, 200]);
    expect(rowsClose).toHaveBeenCalledTimes(3);
    expect(alertsUpdate).toHaveBeenCalledTimes(3);
    expect(alertsRead).toHaveBeenCalledTimes(3);
    expect(
      feedItems.map((items: Array<AlertStateChangeFeedItem>): number => {
        return items.length;
      }),
    ).toEqual([500, 500, 200]);
    expect(clocks).toHaveBeenCalledTimes(3);
    expect(aloneMove).not.toHaveBeenCalled();
  });

  test("the state's list is read so it holds the state the alerts move into", async () => {
    const ids: Array<ObjectID> = addAlerts(1, CREATED);

    await move(ids, ACKNOWLEDGED);

    expect(statesRead).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      stateId: stateIdOf(ACKNOWLEDGED),
    });
  });

  test("each alert is moved once, however often it is named", async () => {
    const first: ObjectID = addAlert(1, CREATED);
    const second: ObjectID = addAlert(2, CREATED);

    const result: AlertStatesChangeResult = await move(
      [first, new ObjectID(first.toString().toUpperCase()), second, first],
      ACKNOWLEDGED,
    );

    expect(keysOf(result.movedAlertIds)).toEqual(keysOf([first, second]));
    expect(insertedRows[0]).toHaveLength(2);
    expect(lockTake).toHaveBeenCalledTimes(2);
  });

  test("no alerts: nothing is read, nothing is written", async () => {
    const result: AlertStatesChangeResult = await move([], ACKNOWLEDGED);

    expect(result.movedAlertIds).toEqual([]);
    await expect(result.followUp).resolves.toBeUndefined();
    expect(statesRead).not.toHaveBeenCalled();
    expect(stateRead).not.toHaveBeenCalled();
    expect(timelineRead).not.toHaveBeenCalled();
    expect(lockTake).not.toHaveBeenCalled();
    expect(rowsInsert).not.toHaveBeenCalled();
  });

  test("a state that is not the project's is refused, and nothing is locked or written", async () => {
    const ids: Array<ObjectID> = addAlerts(2, CREATED);

    await expect(move(ids, UNLISTED_STATE_ID)).rejects.toBeInstanceOf(
      BadDataException,
    );

    expect(lockTake).not.toHaveBeenCalled();
    expect(timelineRead).not.toHaveBeenCalled();
    expect(rowsInsert).not.toHaveBeenCalled();
    expect(alertsUpdate).not.toHaveBeenCalled();
    expect(aloneMove).not.toHaveBeenCalled();
  });
});

describe("each alert's own lock", () => {
  test("is the one a change of its state takes, taken in the order of the alerts' ids, and given back however the chunk ends", async () => {
    const ids: Array<ObjectID> = [
      addAlert(3, CREATED),
      addAlert(1, CREATED),
      addAlert(2, CREATED),
    ];

    await move(ids, ACKNOWLEDGED);

    // AlertStateTimelineService.onBeforeCreate takes "AlertStateTimeline.create".
    expect(Array.from(lockNamespaces)).toEqual(["AlertStateTimeline.create"]);

    const taken: Array<string> = events.filter((event: string): boolean => {
      return event.startsWith("take:");
    });
    expect(taken).toEqual(
      [1, 2, 3].map((n: number): string => {
        return `take:${keyOf(alertIdOf(n))}`;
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

  test("every lock is given back before any alert is moved on its own: that move takes the same lock", async () => {
    const together: ObjectID = addAlert(1, CREATED);
    const alone: ObjectID = addAlert(2, null);

    await move([together, alone], ACKNOWLEDGED);

    const aloneAt: number = events.indexOf(`alone:${keyOf(alone)}`);
    expect(aloneAt).toBeGreaterThan(
      events.indexOf(`giveBack:${keyOf(together)}`),
    );
    expect(aloneAt).toBeGreaterThan(events.indexOf(`giveBack:${keyOf(alone)}`));
  });

  test("a lock that cannot be had does not stop the move, as it does not stop one alert's", async () => {
    const ids: Array<ObjectID> = addAlerts(2, CREATED);
    nullLocks.add(keyOf(ids[1]!));

    const result: AlertStatesChangeResult = await move(ids, ACKNOWLEDGED);

    expect(keysOf(result.movedAlertIds)).toEqual(keysOf(ids));
    expect(insertedRows[0]).toHaveLength(2);
  });
});

describe("the one state move rule", () => {
  test("an alert in that state already, or past it, is left where it is", async () => {
    const created: ObjectID = addAlert(1, CREATED);
    const acknowledged: ObjectID = addAlert(2, ACKNOWLEDGED);
    const resolved: ObjectID = addAlert(3, RESOLVED);
    const closed: ObjectID = addAlert(4, CLOSED);

    const result: AlertStatesChangeResult = await move(
      [created, acknowledged, resolved, closed],
      ACKNOWLEDGED,
    );

    expect(keysOf(result.movedAlertIds)).toEqual([keyOf(created)]);
    expect(result.movedAloneAlertIds).toEqual([]);
    expect(result.failedAlertIds).toEqual([]);
    expect(
      insertedRows[0]!.map((row: AlertStateTimeline): string => {
        return keyOf(row.alertId!);
      }),
    ).toEqual([keyOf(created)]);
    expect(aloneMove).not.toHaveBeenCalled();
  });

  test("a chunk with every alert there already writes nothing, and nothing follows", async () => {
    const ids: Array<ObjectID> = [addAlert(1, RESOLVED), addAlert(2, CLOSED)];

    const result: AlertStatesChangeResult = await move(ids, RESOLVED);
    await result.followUp;

    expect(result.movedAlertIds).toEqual([]);
    expect(rowsInsert).not.toHaveBeenCalled();
    expect(rowsClose).not.toHaveBeenCalled();
    expect(alertsUpdate).not.toHaveBeenCalled();
    expect(feedInsert).not.toHaveBeenCalled();
    expect(clocks).not.toHaveBeenCalled();
    expect(metricsRefresh).not.toHaveBeenCalled();
    // Each lock taken is given back all the same.
    expect(lockGiveBack).toHaveBeenCalledTimes(2);
  });
});

describe("an alert moved on its own, as it always was", () => {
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
      const together: ObjectID = addAlert(1, CREATED);
      const alone: ObjectID = addAlert(2, null, {
        rows: rows,
        waiting: waiting,
      });

      const result: AlertStatesChangeResult = await move(
        [together, alone],
        RESOLVED,
      );

      expect(keysOf(result.movedAlertIds)).toEqual([keyOf(together)]);
      expect(keysOf(result.movedAloneAlertIds)).toEqual([keyOf(alone)]);
      expect(result.failedAlertIds).toEqual([]);

      expect(aloneMove).toHaveBeenCalledTimes(1);
      expect(aloneMove).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        alertId: alone,
        alertStateId: stateIdOf(RESOLVED),
        notifyOwners: false,
        rootCause: CAUSE,
        stateChangeLog: undefined,
        props: { isRoot: true },
      });

      // Not among the rows written together, nor their feed or clocks.
      expect(
        insertedRows[0]!.map((row: AlertStateTimeline): string => {
          return keyOf(row.alertId!);
        }),
      ).toEqual([keyOf(together)]);
      expect(feedItems[0]).toHaveLength(1);
      expect(clocks.mock.calls[0][0].records).toHaveLength(1);
    },
  );

  test("whether state changes wait in their lines is asked once a chunk, for every alert of it", async () => {
    const ids: Array<ObjectID> = addAlerts(3, CREATED);

    await move(ids, ACKNOWLEDGED);

    expect(waitingRead).toHaveBeenCalledTimes(1);
    expect(waitingRead.mock.calls[0][0]).toBe(CreatedRecordType.Alert);
    expect(keysOf(waitingRead.mock.calls[0][1])).toEqual(keysOf(ids));
  });

  test("one that fails is logged and counted as failed, and the next is still moved", async () => {
    const failing: ObjectID = addAlert(1, null);
    const next: ObjectID = addAlert(2, null);
    failingAloneMoves.add(keyOf(failing));

    const result: AlertStatesChangeResult = await move(
      [failing, next],
      ACKNOWLEDGED,
    );

    expect(keysOf(result.failedAlertIds)).toEqual([keyOf(failing)]);
    expect(keysOf(result.movedAloneAlertIds)).toEqual([keyOf(next)]);
    expect(logger.error).toHaveBeenCalled();
  });
});

describe("a chunk that cannot be written", () => {
  test("is logged, its alerts counted as failed, its locks given back - and the next chunk goes on", async () => {
    const ids: Array<ObjectID> = addAlerts(501, CREATED);
    failingInserts.add(1);

    const result: AlertStatesChangeResult = await move(ids, ACKNOWLEDGED);

    expect(keysOf(result.failedAlertIds)).toEqual(keysOf(ids.slice(0, 500)));
    expect(keysOf(result.movedAlertIds)).toEqual([keyOf(ids[500]!)]);
    expect(logger.error).toHaveBeenCalled();

    expect(lockGiveBack).toHaveBeenCalledTimes(501);
    // Only the second chunk is ended, written, recorded and clocked.
    expect(rowsClose).toHaveBeenCalledTimes(1);
    expect(alertsUpdate).toHaveBeenCalledTimes(1);
    expect(feedItems).toHaveLength(1);
    expect(feedItems[0]).toHaveLength(1);
    expect(clocks).toHaveBeenCalledTimes(1);
  });
});

describe("each moved alert's feed entry", () => {
  test.each([
    { target: ACKNOWLEDGED, emoji: "👀" },
    { target: RESOLVED, emoji: "✅" },
    { target: CLOSED, emoji: "✅" },
  ])(
    "into $target.name: worded as its own move words it, in one INSERT, filed without a post of its own",
    async ({ target, emoji }: { target: AlertState; emoji: string }) => {
      const prefixed: ObjectID = addAlert(7, CREATED, {
        numberWithPrefix: "ALR-7",
      });
      const plain: ObjectID = addAlert(8, CREATED);

      await move([prefixed, plain], target);

      expect(feedItems).toHaveLength(1);
      expect(feedItems[0]).toEqual([
        {
          alertId: prefixed,
          projectId: PROJECT_ID,
          displayColor: target.color,
          postedAt: NOW,
          ...AlertStateTimelineService.getStateChangeFeedText({
            stateEmoji: emoji,
            alertNumberDisplay: "ALR-7",
            alertLink: linkOf(prefixed),
            stateName: target.name!,
            rootCause: CAUSE,
          }),
        },
        {
          alertId: plain,
          projectId: PROJECT_ID,
          displayColor: target.color,
          postedAt: NOW,
          ...AlertStateTimelineService.getStateChangeFeedText({
            stateEmoji: emoji,
            alertNumberDisplay: "#8",
            alertLink: linkOf(plain),
            stateName: target.name!,
            rootCause: CAUSE,
          }),
        },
      ]);

      const first: AlertStateChangeFeedItem = feedItems[0]![0]!;
      expect(first.feedInfoInMarkdown.startsWith(emoji)).toBe(true);
      expect(first.feedInfoInMarkdown).toContain(target.name!);
      expect(first.moreInformationInMarkdown).toContain("Cause:");

      /*
       * Not posted where the alerts' rules post: their episode or incident
       * counts them, once. Their own channels are told apart (#12682).
       */
      expect(feedPost).not.toHaveBeenCalled();
    },
  );
});

describe("the on-call policies that page again after an acknowledgement", () => {
  test("are told once a chunk, of each alert moved together and the state it moved from", async () => {
    const created: ObjectID = addAlert(1, CREATED);
    const acknowledged: ObjectID = addAlert(2, ACKNOWLEDGED);
    const left: ObjectID = addAlert(3, RESOLVED);
    const alone: ObjectID = addAlert(4, null);

    await move([created, acknowledged, left, alone], RESOLVED);

    expect(clocks).toHaveBeenCalledTimes(1);
    expect(clocks).toHaveBeenCalledWith({
      kind: "alert",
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
  test("each moved alert's metrics and measurements are worked out again; one that fails does not stop the others", async () => {
    const ids: Array<ObjectID> = addAlerts(3, CREATED);
    const alone: ObjectID = addAlert(9, null);
    metricsRefresh.mockImplementation((async (data: {
      alertId: ObjectID;
    }): Promise<void> => {
      if (keyOf(data.alertId) === keyOf(ids[0]!)) {
        throw new Error("metrics down");
      }
    }) as never);

    const result: AlertStatesChangeResult = await move(
      [...ids, alone],
      ACKNOWLEDGED,
    );
    await expect(result.followUp).resolves.toBeUndefined();

    // The alert moved on its own has them worked out by its own move.
    expect(
      metricsRefresh.mock.calls.map(
        (call: Array<{ alertId: ObjectID }>): string => {
          return keyOf(call[0]!.alertId);
        },
      ),
    ).toEqual(keysOf(ids));
    expect(
      measurementsRecompute.mock.calls.map(
        (call: Array<{ alertId: ObjectID }>): string => {
          return keyOf(call[0]!.alertId);
        },
      ),
    ).toEqual(keysOf(ids));
    expect(logger.error).toHaveBeenCalled();
  });

  test("the card is refreshed for the alerts whose Slack or Microsoft Teams message shows one, and only those", async () => {
    const ids: Array<ObjectID> = addAlerts(3, CREATED);
    world.withCards.add(keyOf(ids[1]!));

    const result: AlertStatesChangeResult = await move(ids, ACKNOWLEDGED);
    await result.followUp;

    // Which have one, asked once for them all.
    expect(liveMessagesRead).toHaveBeenCalledTimes(1);
    expect(cardRefresh).toHaveBeenCalledTimes(1);
    expect(cardRefresh).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      recordType: WorkspaceLiveMessageAnnouncementRecordType.Alert,
      recordId: ids[1],
      stateName: "Acknowledged",
      stateEmoji: "👀",
      isAcknowledged: true,
      isResolved: false,
    });
  });

  test("the people following the form request an alert came from are told once", async () => {
    const ids: Array<ObjectID> = addAlerts(3, CREATED);
    world.formSubmissionsOf = [ids[0]!, ids[0]!, ids[2]!];

    const result: AlertStatesChangeResult = await move(ids, RESOLVED);
    await result.followUp;

    expect(formSubmissionsRead).toHaveBeenCalledTimes(1);
    expect(formFollowersTold).toHaveBeenCalledTimes(2);
    expect(formFollowersTold).toHaveBeenCalledWith({
      recordType: FormTargetType.Alert,
      recordId: ids[0],
      projectId: PROJECT_ID,
      stateId: stateIdOf(RESOLVED),
    });
    expect(formFollowersTold).toHaveBeenCalledWith({
      recordType: FormTargetType.Alert,
      recordId: ids[2],
      projectId: PROJECT_ID,
      stateId: stateIdOf(RESOLVED),
    });
  });

  test("a move that resolves them grades OneUptime AI's completed investigations of the alerts it investigated", async () => {
    const investigated: ObjectID = addAlert(1, CREATED);
    const notInvestigated: ObjectID = addAlert(2, ACKNOWLEDGED);
    world.investigated.add(keyOf(investigated));

    const result: AlertStatesChangeResult = await move(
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
        triggeredByAlertId: unknown;
      };
    } = investigationsRead.mock.calls[0][0];
    expect(read.query.projectId).toEqual(PROJECT_ID);
    expect(read.query.runType).toBe(AIRunType.Investigation);
    expect(read.query.status).toBe(AIRunStatus.Completed);
    expect(Array.from(idsIn(read.query.triggeredByAlertId))).toEqual(
      keysOf([investigated, notInvestigated]),
    );

    expect(investigationGrade).toHaveBeenCalledTimes(1);
    expect(investigationGrade).toHaveBeenCalledWith({
      alertId: investigated,
      projectId: PROJECT_ID,
      writtenRootCause: undefined,
    });
  });

  test("only the alerts the move resolves are graded, not those resolved before it", async () => {
    const resolvedBefore: ObjectID = addAlert(1, RESOLVED);
    const resolvedNow: ObjectID = addAlert(2, ACKNOWLEDGED);
    world.investigated.add(keyOf(resolvedBefore));
    world.investigated.add(keyOf(resolvedNow));

    const result: AlertStatesChangeResult = await move(
      [resolvedBefore, resolvedNow],
      CLOSED,
    );
    await result.followUp;

    expect(
      Array.from(
        idsIn(investigationsRead.mock.calls[0][0].query.triggeredByAlertId),
      ),
    ).toEqual([keyOf(resolvedNow)]);
    expect(investigationGrade).toHaveBeenCalledTimes(1);
    expect(investigationGrade.mock.calls[0][0].alertId).toEqual(resolvedNow);
  });

  test("a move into the project's last state archives each alert's own channels, telling them first", async () => {
    const withChannels: ObjectID = addAlert(5, CREATED, {
      numberWithPrefix: "ALR-5",
      ownChannels: true,
    });
    const withoutChannels: ObjectID = addAlert(6, CREATED);

    const result: AlertStatesChangeResult = await move(
      [withChannels, withoutChannels],
      CLOSED,
    );
    await result.followUp;

    expect(channelsArchive).toHaveBeenCalledTimes(1);
    expect(channelsArchive).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      notificationFor: { alertId: withChannels },
      sendMessageBeforeArchiving: {
        _type: "WorkspacePayloadMarkdown",
        text: AlertStateTimelineService.getArchiveMessage({
          alertNumberDisplay: "ALR-5",
          alertLink: linkOf(withChannels),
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
    const ids: Array<ObjectID> = addAlerts(2, CREATED, 1);
    world.investigated.add(keyOf(ids[0]!));
    world.alerts.get(keyOf(ids[1]!))!.ownChannels = true;

    const result: AlertStatesChangeResult = await move(ids, ACKNOWLEDGED);
    await result.followUp;

    expect(investigationsRead).not.toHaveBeenCalled();
    expect(investigationGrade).not.toHaveBeenCalled();
    expect(channelsArchive).not.toHaveBeenCalled();
  });

  test("a move into Resolved, not the last state, archives nothing", async () => {
    addAlert(1, CREATED, { ownChannels: true });

    const result: AlertStatesChangeResult = await move(
      [alertIdOf(1)],
      RESOLVED,
    );
    await result.followUp;

    expect(channelsArchive).not.toHaveBeenCalled();
  });

  test("never fails: a part that cannot run is logged, and the parts after it still run", async () => {
    const ids: Array<ObjectID> = addAlerts(2, CREATED);
    world.formSubmissionsOf = [ids[0]!];
    liveMessagesRead.mockImplementation((async (): Promise<void> => {
      throw new Error("connection reset");
    }) as never);

    const result: AlertStatesChangeResult = await move(ids, RESOLVED);

    await expect(result.followUp).resolves.toBeUndefined();
    expect(cardRefresh).not.toHaveBeenCalled();
    expect(formFollowersTold).toHaveBeenCalledTimes(1);
    expect(logger.error).toHaveBeenCalled();
  });

  test("runs on its own: the moves are written and returned without waiting for it", async () => {
    const ids: Array<ObjectID> = addAlerts(2, CREATED);
    const pending: Array<() => void> = [];
    metricsRefresh.mockImplementation((() => {
      return new Promise<void>((resolve: () => void) => {
        pending.push(resolve);
      });
    }) as never);

    const result: AlertStatesChangeResult = await move(ids, ACKNOWLEDGED);
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });

    // Returned, written, while the metrics are still being worked out.
    expect(keysOf(result.movedAlertIds)).toEqual(keysOf(ids));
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
 * #12329 posted the alerts' moves nowhere, so a channel that hears of every
 * alert is not told a thousand times. An alert's own channel - one a rule
 * with "Create a channel for each alert" opened for it - heard nothing then
 * of its episode acknowledging it. Now it is told, as the alert's own move
 * tells it, and only it: the existing channels and chats its rules name are
 * left out (onlyRecordChannels), and hear of the move from the episode or
 * incident that made it, once.
 */
describe("each moved alert's own channels", () => {
  interface ToldMessage {
    projectId: ObjectID;
    notificationFor: { alertId: ObjectID };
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

  function toldAlerts(): Array<string> {
    return told().map((message: ToldMessage): string => {
      return keyOf(message.notificationFor.alertId);
    });
  }

  function toldAndArchived(): Array<string> {
    return events.filter((event: string): boolean => {
      return event.startsWith("told:") || event.startsWith("archived:");
    });
  }

  test("REGRESSION: an alert with a channel of its own is told there once when its episode acknowledges it - and only there", async () => {
    const withChannel: ObjectID = addAlert(5, CREATED, {
      numberWithPrefix: "ALR-5",
      ownChannels: true,
    });
    const withoutChannel: ObjectID = addAlert(6, CREATED);

    const result: AlertStatesChangeResult = await move(
      [withChannel, withoutChannel],
      ACKNOWLEDGED,
    );
    await result.followUp;

    expect(ownChannelsTold).toHaveBeenCalledTimes(1);
    expect(ownChannelsTold).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      notificationFor: { alertId: withChannel },
      feedInfoInMarkdown: AlertStateTimelineService.getStateChangeFeedText({
        stateEmoji: "👀",
        alertNumberDisplay: "ALR-5",
        alertLink: linkOf(withChannel),
        stateName: "Acknowledged",
        rootCause: undefined,
      }).feedInfoInMarkdown,
      workspaceNotification: {
        sendWorkspaceNotification: true,
        // Never the channels and chats the alerts share.
        onlyRecordChannels: true,
        updateKinds: [NotificationRuleUpdateKind.StateChanges],
      },
    });

    // Not at Acknowledged: its channel stays.
    expect(channelsArchive).not.toHaveBeenCalled();
  });

  test("every alert with a channel of its own is told, each in its own message, never more than five at a time", async () => {
    const ids: Array<ObjectID> = [];

    for (let n: number = 1; n <= 12; n++) {
      ids.push(addAlert(n, CREATED, { ownChannels: n % 4 !== 0 }));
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

    const result: AlertStatesChangeResult = await move(ids, ACKNOWLEDGED);
    await result.followUp;

    expect(toldAlerts()).toEqual(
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
    const open: ObjectID = addAlert(1, ACKNOWLEDGED, { ownChannels: true });
    const resolved: ObjectID = addAlert(2, RESOLVED, { ownChannels: true });

    const result: AlertStatesChangeResult = await move(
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
              keyOf(message.notificationFor.alertId),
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

  test("an alert that has moved on since - a monitor resolved it a moment later - is not told, nor archived", async () => {
    const movedOn: ObjectID = addAlert(1, CREATED, { ownChannels: true });
    const stillThere: ObjectID = addAlert(2, CREATED, { ownChannels: true });
    world.movedOn.set(keyOf(movedOn), stateIdOf(ACKNOWLEDGED));

    const result: AlertStatesChangeResult = await move(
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
      select: { currentAlertStateId: true },
      props: { isRoot: true },
    });
  });

  test("an alert whose state cannot be read is not told, and the others are", async () => {
    const unreadable: ObjectID = addAlert(1, CREATED, { ownChannels: true });
    const readable: ObjectID = addAlert(2, CREATED, { ownChannels: true });
    world.unreadable.add(keyOf(unreadable));

    const result: AlertStatesChangeResult = await move(
      [unreadable, readable],
      ACKNOWLEDGED,
    );
    await expect(result.followUp).resolves.toBeUndefined();

    expect(toldAlerts()).toEqual([keyOf(readable)]);
    expect(logger.error).toHaveBeenCalled();
  });

  test("a post that fails is logged: its channels are still archived at the last state, and the other alerts still told", async () => {
    const failing: ObjectID = addAlert(1, CREATED, { ownChannels: true });
    const other: ObjectID = addAlert(2, CREATED, { ownChannels: true });

    ownChannelsTold.mockImplementation((async (message: {
      notificationFor: { alertId: ObjectID };
    }): Promise<void> => {
      events.push(`told:${keyOf(message.notificationFor.alertId)}`);

      if (keyOf(message.notificationFor.alertId) === keyOf(failing)) {
        throw new Error("Slack is down");
      }
    }) as never);

    const result: AlertStatesChangeResult = await move(
      [failing, other],
      CLOSED,
    );
    await expect(result.followUp).resolves.toBeUndefined();

    expect(ownChannelsTold).toHaveBeenCalledTimes(2);
    expect(channelsArchive).toHaveBeenCalledTimes(2);
    expect(logger.error).toHaveBeenCalled();
  });

  test("an alert moved on its own is told by its own move, not here; one already there is not told at all", async () => {
    const alone: ObjectID = addAlert(1, null, { ownChannels: true });
    const there: ObjectID = addAlert(2, ACKNOWLEDGED, { ownChannels: true });
    const moved: ObjectID = addAlert(3, CREATED, { ownChannels: true });

    const result: AlertStatesChangeResult = await move(
      [alone, there, moved],
      ACKNOWLEDGED,
    );
    await result.followUp;

    expect(aloneMove).toHaveBeenCalledTimes(1);
    expect(toldAlerts()).toEqual([keyOf(moved)]);
  });

  test("told before anything else follows the moves: a channel hears of the move as soon as it can", async () => {
    const id: ObjectID = addAlert(1, CREATED, { ownChannels: true });
    metricsRefresh.mockImplementation((async (): Promise<void> => {
      events.push("metrics");
    }) as never);

    const result: AlertStatesChangeResult = await move([id], ACKNOWLEDGED);
    await result.followUp;

    expect(events.indexOf(`told:${keyOf(id)}`)).toBeGreaterThan(-1);
    expect(events.indexOf(`told:${keyOf(id)}`)).toBeLessThan(
      events.indexOf("metrics"),
    );
  });
});

/*
 * THE CHANNELS THAT HEAR OF THE ALERTS, BUT NOT OF WHAT MOVED THEM (#12717).
 *
 * #alerts - named by alert rules, by no episode rule - heard nothing
 * when an episode moved its alerts. Now, once the episode has moved them
 * all, it is told once: of one alert by that alert's own line, of several
 * in one message that names them.
 */
describe("the channels that hear of the alerts, but not of what moved them", () => {
  const EPISODE_ID: ObjectID = new ObjectID(
    "12717000-0000-4000-8000-0000000000e1",
  );
  const MOVED_WITH: AlertsMovedWith = {
    notificationFor: { alertEpisodeId: EPISODE_ID },
    displayName: "Episode #12",
    link: "https://oneuptime.test/episodes/12",
    postedAs: {
      updateKinds: [NotificationRuleUpdateKind.ResolvedAndReopened],
    },
  };

  interface SharedMessage {
    alert: AlertMovedTogether;
    sayTogetherAs: string;
    notification: {
      projectId: ObjectID;
      notificationFor: { alertId: ObjectID };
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

  function movedAlert(n: number, from: AlertState): AlertMovedTogether {
    const id: ObjectID = alertIdOf(n);

    return {
      alertId: id,
      previousStateId: stateIdOf(from),
      numberDisplay: `ALR-${n}`,
      link: linkOf(id),
    };
  }

  async function tell(
    alerts: Array<AlertMovedTogether>,
    movedWith: AlertsMovedWith = MOVED_WITH,
  ): Promise<void> {
    await AlertStatesChange.tellSharedChannels({
      projectId: PROJECT_ID,
      alertStateId: stateIdOf(RESOLVED),
      alerts: alerts,
      movedWith: movedWith,
    });
  }

  function sent(): TogetherCall {
    expect(together).toHaveBeenCalledTimes(1);
    return together.mock.calls[0]![0] as TogetherCall;
  }

  test("the moves' result names the alerts moved together, as what is said of their move names them", async () => {
    const first: ObjectID = addAlert(5, CREATED, { numberWithPrefix: "ALR-5" });
    const second: ObjectID = addAlert(6, ACKNOWLEDGED, {
      numberWithPrefix: "ALR-6",
    });
    // No open row: moved on its own, and not named here.
    const alone: ObjectID = addAlert(7, null);

    const result: AlertStatesChangeResult = await move(
      [first, second, alone],
      RESOLVED,
    );
    await result.followUp;

    expect(result.movedAlerts).toEqual([
      {
        alertId: first,
        previousStateId: stateIdOf(CREATED),
        numberDisplay: "ALR-5",
        link: linkOf(first),
      },
      {
        alertId: second,
        previousStateId: stateIdOf(ACKNOWLEDGED),
        numberDisplay: "ALR-6",
        link: linkOf(second),
      },
    ]);
  });

  test("REGRESSION: told in the channels their rules name, each by its own line - not where the episode's post goes", async () => {
    const alerts: Array<AlertMovedTogether> = [
      movedAlert(1, ACKNOWLEDGED),
      movedAlert(2, CREATED),
    ];

    await tell(alerts);

    expect(hasSharedRules).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      eventType: NotificationRuleEventType.Alert,
    });

    const call: TogetherCall = sent();
    expect(call.projectId).toEqual(PROJECT_ID);
    // Only the channels and chats their rules name: their own are told apart.
    expect(call.sharedChannelsOnly).toBe(true);
    // Not where the episode's own post, which counts them, goes.
    expect(call.exceptWhereHeard).toEqual({
      notificationFor: { alertEpisodeId: EPISODE_ID },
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
      alerts.map((alert: AlertMovedTogether): unknown => {
        return {
          projectId: PROJECT_ID,
          notificationFor: { alertId: alert.alertId },
          feedInfoInMarkdown: AlertStateTimelineService.getStateChangeFeedText({
            stateEmoji: "✅",
            alertNumberDisplay: alert.numberDisplay,
            alertLink: alert.link,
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
      AlertStatesChange.getMarkdownOfMany({
        stateEmoji: "✅",
        stateName: "Resolved",
        alerts: alerts,
        movedWith: MOVED_WITH,
      }),
    );
  });

  test("a change that was not posted - the episode's first state - leaves no channel out", async () => {
    await tell([movedAlert(1, ACKNOWLEDGED)], {
      ...MOVED_WITH,
      postedAs: null,
    });

    expect(sent().exceptWhereHeard).toBeUndefined();
  });

  test("a project whose alert rules post to no existing channel or chat: nothing is read or sent", async () => {
    hasSharedRules.mockResolvedValue(false as never);
    statesRead.mockClear();
    stateRead.mockClear();

    await tell([movedAlert(1, ACKNOWLEDGED)]);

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

    await expect(tell([movedAlert(1, ACKNOWLEDGED)])).resolves.toBeUndefined();

    expect(logger.error).toHaveBeenCalled();
  });
});

describe("AlertStatesChange.getMarkdownOfMany", () => {
  function many(count: number): Array<AlertMovedTogether> {
    return Array.from(
      { length: count },
      (_value: unknown, index: number): AlertMovedTogether => {
        const id: ObjectID = alertIdOf(index + 1);

        return {
          alertId: id,
          previousStateId: stateIdOf(ACKNOWLEDGED),
          numberDisplay: `ALR-${index + 1}`,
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
    const markdown: string = AlertStatesChange.getMarkdownOfMany({
      stateEmoji: "✅",
      stateName: "Resolved",
      alerts: many(2),
      movedWith: WITH,
    });

    expect(markdown).toBe(
      `✅ Changed the State of **2 Alerts** to **Resolved** with **[Episode #12](https://oneuptime.test/episodes/12)**:\n- [Alert ALR-1](${linkOf(alertIdOf(1))})\n- [Alert ALR-2](${linkOf(alertIdOf(2))})`,
    );
  });

  test("one is one alert", () => {
    expect(
      AlertStatesChange.getMarkdownOfMany({
        stateEmoji: "👀",
        stateName: "Acknowledged",
        alerts: many(1),
        movedWith: WITH,
      }),
    ).toContain("**1 Alert** to **Acknowledged**");
  });

  test("names the first ALERTS_NAMED and counts the rest", () => {
    const markdown: string = AlertStatesChange.getMarkdownOfMany({
      stateEmoji: "✅",
      stateName: "Resolved",
      alerts: many(1000),
      movedWith: WITH,
    });

    expect(AlertStatesChange.ALERTS_NAMED).toBe(20);
    expect(markdown).toContain("**1000 Alerts**");
    expect(markdown.match(/^- \[/gm)).toHaveLength(20);
    expect(markdown).toContain("[Alert ALR-20]");
    expect(markdown).not.toContain("[Alert ALR-21]");
    expect(markdown.endsWith("_And 980 more._")).toBe(true);
  });

  test("a state named with Markdown is said as text", () => {
    expect(
      AlertStatesChange.getMarkdownOfMany({
        stateEmoji: "➡️",
        stateName: "Investigating *now*",
        alerts: many(1),
        movedWith: WITH,
      }),
    ).toContain("to **Investigating \\*now\\***");
  });
});
