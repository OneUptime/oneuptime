import Alert from "Common/Models/DatabaseModels/Alert";
import AlertEpisode from "Common/Models/DatabaseModels/AlertEpisode";
import AlertEpisodeFeed from "Common/Models/DatabaseModels/AlertEpisodeFeed";
import AlertFeed from "Common/Models/DatabaseModels/AlertFeed";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import IncidentEpisode from "Common/Models/DatabaseModels/IncidentEpisode";
import IncidentEpisodeFeed from "Common/Models/DatabaseModels/IncidentEpisodeFeed";
import IncidentFeed from "Common/Models/DatabaseModels/IncidentFeed";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyExecutionLog from "Common/Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import AlertEpisodeFeedService from "Common/Server/Services/AlertEpisodeFeedService";
import AlertEpisodeService from "Common/Server/Services/AlertEpisodeService";
import AlertFeedService from "Common/Server/Services/AlertFeedService";
import AlertService from "Common/Server/Services/AlertService";
import AlertStateService from "Common/Server/Services/AlertStateService";
import IncidentEpisodeFeedService from "Common/Server/Services/IncidentEpisodeFeedService";
import IncidentEpisodeService from "Common/Server/Services/IncidentEpisodeService";
import IncidentFeedService from "Common/Server/Services/IncidentFeedService";
import OnCallDutyPolicyExecutionLogService from "Common/Server/Services/OnCallDutyPolicyExecutionLogService";
import OnCallDutyPolicyService from "Common/Server/Services/OnCallDutyPolicyService";
import ProjectMilestoneService from "Common/Server/Services/ProjectMilestoneService";
import OnCallPoliciesStart, {
  OnCallPoliciesStartRecord,
} from "Common/Server/Utils/OnCall/OnCallPoliciesStart";
import { ON_CALL_RUN_STARTED_FEED_MAX_TRIES } from "Common/Server/Utils/OnCall/OnCallRunStartedFeedPending";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import ObjectID from "Common/Types/ObjectID";
import OnCallDutyPolicyStatus from "Common/Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import PositiveNumber from "Common/Types/PositiveNumber";
import UserNotificationEventType from "Common/Types/UserNotification/UserNotificationEventType";
import {
  ALERT_EPISODE_ID,
  ALERT_ID,
  INCIDENT_EPISODE_ID,
} from "Common/Tests/Server/Utils/OnCall/EmptyLevelWorld";
import {
  ANA,
  BOB,
  CARL,
  DANA,
  INCIDENT_ID,
  POLICY_ID,
  PROJECT_ID,
  START,
} from "Common/Tests/Server/Utils/OnCall/PassOnWorld";
import RunCron from "../../../../FeatureSet/Workers/Utils/Cron";
import "../../../../FeatureSet/Workers/Jobs/OnCallDutyPolicyExecutionLog/ExecutePendingExecutions";
import "../../../../FeatureSet/Workers/Jobs/OnCallDutyPolicyExecutionLog/TimeoutStuckExecutions";
import PolicyRunFailureWorld, {
  ACKNOWLEDGED_STATE,
  CREATED_STATE,
  FailurePoint,
  connectionReset,
} from "./PolicyRunFailureWorld";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * AN ON-CALL RUN'S "STARTED" (OR "WAITING") ENTRY IN ITS RECORD'S FEED
 * SURVIVES FAILED WRITES AND SERVER STOPS (#13627).
 *
 * Every policy run for an incident, an alert, an alert episode or an
 * incident episode writes one entry to that record's feed when it starts
 * (or begins waiting), and a held run writes "started paging" once its hold
 * ends. Driven through the REAL:
 *   - OnCallDutyPolicyExecutionLogService.onCreateSuccess, startWaitingRun,
 *     and onUpdateSuccess -> addRunStatusToFeed,
 *   - IncidentFeedService.createIncidentFeedItem,
 *     AlertFeedService.createAlertFeedItem,
 *     AlertEpisodeFeedService.createAlertEpisodeFeedItem, and
 *     IncidentEpisodeFeedService.createIncidentEpisodeFeedItem (with only
 *     their underlying create/findBy database methods stood in, so
 *     throwIfNotWritten is exercised for real),
 *   - TimeoutStuckExecutions and ExecutePendingExecutions worker ticks,
 *   - OnCallEscalationAdvance and OnCallPoliciesStart,
 *   - over PolicyRunFailureWorld.
 */

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(),
  };
});

function registeredTick(name: string): () => Promise<void> {
  return (
    RunCron as unknown as Mock<(...args: Array<unknown>) => void>
  ).mock.calls.find((call: Array<unknown>): boolean => {
    return call[0] === name;
  })![2] as () => Promise<void>;
}

const workerTick: () => Promise<void> = registeredTick(
  "OnCallDutyPolicyExecutionLog:ExecutePendingExecutions",
);
const stuckJobTick: () => Promise<void> = registeredTick(
  "OnCallDutyPolicyExecutionLog:TimeoutStuckExecutions",
);

const MINUTE: number = 60 * 1000;
const ALERT_CREATED_STATE: ObjectID = new ObjectID(
  "13627000-0000-4000-8000-0000000008a1",
);
const ALERT_ACKNOWLEDGED_STATE: ObjectID = new ObjectID(
  "13627000-0000-4000-8000-0000000008a2",
);
const ALERT_RESOLVED_STATE: ObjectID = new ObjectID(
  "13627000-0000-4000-8000-0000000008a3",
);
const POLICY_DASHBOARD_URL: string = `https://oneuptime.test/dashboard/${PROJECT_ID.toString()}/on-call-duty/policies/${POLICY_ID.toString()}`;
const WORKING_HOURS_MESSAGE: string =
  "Waiting for working hours. Paging starts Fri 09:00 (Europe/London).";
const STARTED_EARLY_REASON: string =
  'The record now matches on-call rule "P1", which pages right away.';

type RecordKindName =
  | "incident"
  | "alert"
  | "alert episode"
  | "incident episode";

interface StoredFeedEntry {
  recordKind: RecordKindName;
  recordId: string;
  projectId: string;
  eventType: string;
  feedInfoInMarkdown: string;
  postedAt: Date;
  userId?: string | undefined;
}

interface FeedWritePlan {
  // Number of next feed create calls that reject before inserting.
  failBeforeInsert: number;
  // Number of next feed create calls that insert AND then reject (dropped ACK).
  failAfterInsert: number;
  // Always fail feed create calls.
  failAlways: boolean;
}

const RECORD_KINDS: ReadonlyArray<RecordKindName> = [
  "incident",
  "alert",
  "alert episode",
  "incident episode",
];

let world: PolicyRunFailureWorld;
let feedEntries: Array<StoredFeedEntry>;
let feedPlan: FeedWritePlan;
let feedWriteAttempts: number;
let redisDown: boolean;

function operatorValues(operator: unknown): Array<unknown> {
  return Object.values(
    (operator as { objectLiteralParameters?: Record<string, unknown> })
      .objectLiteralParameters || {},
  );
}

function recordIdOf(kind: RecordKindName): ObjectID {
  switch (kind) {
    case "incident":
      return INCIDENT_ID;
    case "alert":
      return ALERT_ID;
    case "alert episode":
      return ALERT_EPISODE_ID;
    case "incident episode":
      return INCIDENT_EPISODE_ID;
  }
}

function startRecordOf(kind: RecordKindName): OnCallPoliciesStartRecord {
  switch (kind) {
    case "incident":
      return { triggeredByIncidentId: INCIDENT_ID };
    case "alert":
      return { triggeredByAlertId: ALERT_ID };
    case "alert episode":
      return { triggeredByAlertEpisodeId: ALERT_EPISODE_ID };
    case "incident episode":
      return { triggeredByIncidentEpisodeId: INCIDENT_EPISODE_ID };
  }
}

function assignRecordTrigger(
  run: OnCallDutyPolicyExecutionLog,
  kind: RecordKindName,
): OnCallDutyPolicyExecutionLog {
  delete run.triggeredByIncidentId;
  delete run.triggeredByAlertId;
  delete run.triggeredByAlertEpisodeId;
  delete run.triggeredByIncidentEpisodeId;

  switch (kind) {
    case "incident":
      run.triggeredByIncidentId = INCIDENT_ID;
      run.userNotificationEventType = UserNotificationEventType.IncidentCreated;
      break;
    case "alert":
      run.triggeredByAlertId = ALERT_ID;
      run.userNotificationEventType = UserNotificationEventType.AlertCreated;
      break;
    case "alert episode":
      run.triggeredByAlertEpisodeId = ALERT_EPISODE_ID;
      run.userNotificationEventType =
        UserNotificationEventType.AlertEpisodeCreated;
      break;
    case "incident episode":
      run.triggeredByIncidentEpisodeId = INCIDENT_EPISODE_ID;
      run.userNotificationEventType =
        UserNotificationEventType.IncidentEpisodeCreated;
      break;
  }

  return run;
}

function installFeedStoreFor(
  kind: RecordKindName,
  service: unknown,
  recordField: string,
  eventTypeField: string,
  makeModel: (entry: StoredFeedEntry) => unknown,
): void {
  const svc: Record<string, (...args: Array<unknown>) => Promise<unknown>> =
    service as Record<string, (...args: Array<unknown>) => Promise<unknown>>;

  jest.spyOn(svc, "create").mockImplementation(async (createBy: unknown) => {
    if (world.stopped) {
      throw new Error("The server process stopped here.");
    }

    feedWriteAttempts++;

    const data: Record<string, unknown> = (
      createBy as { data: Record<string, unknown> }
    ).data;

    if (feedPlan.failAlways) {
      throw connectionReset();
    }

    if (feedPlan.failBeforeInsert > 0) {
      feedPlan.failBeforeInsert--;
      throw connectionReset();
    }

    const stored: StoredFeedEntry = {
      recordKind: kind,
      recordId: String(data[recordField] || ""),
      projectId: String(data["projectId"] || ""),
      eventType: String(data[eventTypeField] || ""),
      feedInfoInMarkdown: String(data["feedInfoInMarkdown"] || ""),
      postedAt: data["postedAt"]
        ? new Date(data["postedAt"] as Date)
        : new Date(world.clock),
      userId: data["userId"] ? String(data["userId"]) : undefined,
    };

    feedEntries.push(stored);

    if (feedPlan.failAfterInsert > 0) {
      feedPlan.failAfterInsert--;
      throw connectionReset();
    }

    return Object.assign(makeModel(stored) as Record<string, unknown>, {
      id: ObjectID.generate(),
    });
  });

  jest.spyOn(svc, "findBy").mockImplementation(async (findBy: unknown) => {
    const query: Record<string, unknown> =
      (findBy as { query?: Record<string, unknown> }).query || {};
    const expectedRecordId: string = String(query[recordField] || "");
    const expectedProjectId: string = String(query["projectId"] || "");
    const expectedEventType: string = String(query[eventTypeField] || "");
    const sinceOp: unknown = query["postedAt"];
    const sinceDate: Date | null = sinceOp
      ? new Date(operatorValues(sinceOp)[0] as Date)
      : null;

    return feedEntries
      .filter((entry: StoredFeedEntry): boolean => {
        if (entry.recordKind !== kind) {
          return false;
        }

        if (expectedRecordId && entry.recordId !== expectedRecordId) {
          return false;
        }

        if (expectedProjectId && entry.projectId !== expectedProjectId) {
          return false;
        }

        if (expectedEventType && entry.eventType !== expectedEventType) {
          return false;
        }

        if (sinceDate && entry.postedAt.getTime() < sinceDate.getTime()) {
          return false;
        }

        return true;
      })
      .map((entry: StoredFeedEntry) => {
        return makeModel(entry);
      });
  });
}

function installAdditionalRecordServices(): void {
  const alertStates: Array<AlertState> = [
    [ALERT_CREATED_STATE, 1, "isCreatedState"],
    [ALERT_ACKNOWLEDGED_STATE, 2, "isAcknowledgedState"],
    [ALERT_RESOLVED_STATE, 3, "isResolvedState"],
  ].map(([id, order, flag]: Array<unknown>): AlertState => {
    const state: AlertState = new AlertState();
    state.id = id as ObjectID;
    state.projectId = PROJECT_ID;
    state.order = order as number;
    (state as unknown as Record<string, boolean>)[flag as string] = true;
    return state;
  });

  jest.spyOn(AlertStateService, "findBy").mockResolvedValue(alertStates);

  jest.spyOn(AlertService, "findBy").mockImplementation((async () => {
    const alert: Alert = new Alert();
    alert.id = ALERT_ID;
    alert.projectId = PROJECT_ID;
    alert.currentAlertStateId = world.isRecordResolved
      ? ALERT_RESOLVED_STATE
      : world.isRecordAcknowledged
        ? ALERT_ACKNOWLEDGED_STATE
        : ALERT_CREATED_STATE;
    return [alert];
  }) as never);

  jest.spyOn(AlertEpisodeService, "findBy").mockImplementation((async () => {
    const episode: AlertEpisode = new AlertEpisode();
    episode.id = ALERT_EPISODE_ID;
    episode.projectId = PROJECT_ID;
    episode.currentAlertStateId = world.isRecordResolved
      ? ALERT_RESOLVED_STATE
      : world.isRecordAcknowledged
        ? ALERT_ACKNOWLEDGED_STATE
        : ALERT_CREATED_STATE;
    return [episode];
  }) as never);

  jest.spyOn(IncidentEpisodeService, "findBy").mockImplementation((async () => {
    const episode: IncidentEpisode = new IncidentEpisode();
    episode.id = INCIDENT_EPISODE_ID;
    episode.projectId = PROJECT_ID;
    episode.currentIncidentStateId = world.isRecordResolved
      ? ACKNOWLEDGED_STATE
      : world.isRecordAcknowledged
        ? ACKNOWLEDGED_STATE
        : CREATED_STATE;
    return [episode];
  }) as never);
}

beforeEach(() => {
  feedEntries = [];
  feedPlan = { failBeforeInsert: 0, failAfterInsert: 0, failAlways: false };
  feedWriteAttempts = 0;
  redisDown = false;

  world = new PolicyRunFailureWorld();
  world.install();
  world.useWorkerTick(workerTick);

  world.addLevel({ order: 1, users: [ANA], escalateAfterInMinutes: 10 });
  world.addLevel({ order: 2, users: [BOB, CARL], escalateAfterInMinutes: 10 });
  world.addLevel({ order: 3, users: [DANA], escalateAfterInMinutes: 10 });

  // Live policy so getPolicyLink builds the real dashboard link.
  const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
  policy.id = POLICY_ID;
  policy.projectId = PROJECT_ID;
  policy.name = "Primary";
  policy.isArchived = false;

  jest
    .spyOn(OnCallDutyPolicyService, "findOneById")
    .mockResolvedValue(policy as never);
  jest
    .spyOn(OnCallDutyPolicyService, "getOnCallDutyPolicyLinkInDashboard")
    .mockResolvedValue(URL.fromString(POLICY_DASHBOARD_URL));

  jest
    .spyOn(ProjectMilestoneService, "reachInBackground")
    .mockImplementation((() => {
      return undefined;
    }) as never);

  // Minutes ago, on the world's clock.
  jest.spyOn(OneUptimeDate, "getSomeMinutesAgo").mockImplementation(((
    minutes: number | PositiveNumber,
  ) => {
    const value: number =
      minutes instanceof PositiveNumber ? minutes.toNumber() : minutes;
    return new Date(world.clock.getTime() - value * MINUTE);
  }) as never);

  // Stuck-run sweep reads from world.runs.
  jest
    .spyOn(OnCallDutyPolicyExecutionLogService, "findAllBy")
    .mockImplementation((async (args: { query: Record<string, unknown> }) => {
      const before: Date = new Date(
        operatorValues(args.query["createdAt"])[0] as Date,
      );

      return world.runs
        .filter((candidate: OnCallDutyPolicyExecutionLog) => {
          return (
            candidate.status === args.query["status"] &&
            candidate.createdAt!.getTime() < before.getTime()
          );
        })
        .map((candidate: OnCallDutyPolicyExecutionLog) => {
          return Object.assign(new OnCallDutyPolicyExecutionLog(), candidate);
        });
    }) as never);

  // Wrap GlobalCache so individual tests can simulate Redis being down.
  const baseGetStrings: (...args: Array<unknown>) => Promise<unknown> = (
    GlobalCache.getStrings as unknown as {
      getMockImplementation: () => (
        ...args: Array<unknown>
      ) => Promise<unknown>;
    }
  ).getMockImplementation()!;
  const baseSetString: (...args: Array<unknown>) => Promise<unknown> = (
    GlobalCache.setString as unknown as {
      getMockImplementation: () => (
        ...args: Array<unknown>
      ) => Promise<unknown>;
    }
  ).getMockImplementation()!;
  const baseDeleteKey: (...args: Array<unknown>) => Promise<unknown> = (
    GlobalCache.deleteKey as unknown as {
      getMockImplementation: () => (
        ...args: Array<unknown>
      ) => Promise<unknown>;
    }
  ).getMockImplementation()!;

  jest.spyOn(GlobalCache, "getStrings").mockImplementation((async (
    ...args: Array<unknown>
  ) => {
    if (redisDown) {
      throw new Error("Redis is unavailable");
    }
    return await baseGetStrings(...args);
  }) as never);
  jest.spyOn(GlobalCache, "setString").mockImplementation((async (
    ...args: Array<unknown>
  ) => {
    if (redisDown) {
      throw new Error("Redis is unavailable");
    }
    return await baseSetString(...args);
  }) as never);
  jest.spyOn(GlobalCache, "deleteKey").mockImplementation((async (
    ...args: Array<unknown>
  ) => {
    if (redisDown) {
      throw new Error("Redis is unavailable");
    }
    return await baseDeleteKey(...args);
  }) as never);

  installAdditionalRecordServices();

  installFeedStoreFor(
    "incident",
    IncidentFeedService,
    "incidentId",
    "incidentFeedEventType",
    (entry: StoredFeedEntry) => {
      const model: IncidentFeed = new IncidentFeed();
      model.feedInfoInMarkdown = entry.feedInfoInMarkdown;
      model.postedAt = entry.postedAt;
      return model;
    },
  );
  installFeedStoreFor(
    "alert",
    AlertFeedService,
    "alertId",
    "alertFeedEventType",
    (entry: StoredFeedEntry) => {
      const model: AlertFeed = new AlertFeed();
      model.feedInfoInMarkdown = entry.feedInfoInMarkdown;
      model.postedAt = entry.postedAt;
      return model;
    },
  );
  installFeedStoreFor(
    "alert episode",
    AlertEpisodeFeedService,
    "alertEpisodeId",
    "alertEpisodeFeedEventType",
    (entry: StoredFeedEntry) => {
      const model: AlertEpisodeFeed = new AlertEpisodeFeed();
      model.feedInfoInMarkdown = entry.feedInfoInMarkdown;
      model.postedAt = entry.postedAt;
      return model;
    },
  );
  installFeedStoreFor(
    "incident episode",
    IncidentEpisodeFeedService,
    "incidentEpisodeId",
    "incidentEpisodeFeedEventType",
    (entry: StoredFeedEntry) => {
      const model: IncidentEpisodeFeed = new IncidentEpisodeFeed();
      model.feedInfoInMarkdown = entry.feedInfoInMarkdown;
      model.postedAt = entry.postedAt;
      return model;
    },
  );
});

afterEach(() => {
  jest.restoreAllMocks();
});

function startedEntries(kind: RecordKindName): Array<StoredFeedEntry> {
  return feedEntries.filter((entry: StoredFeedEntry): boolean => {
    return (
      entry.recordKind === kind &&
      entry.recordId === recordIdOf(kind).toString() &&
      !entry.feedInfoInMarkdown.includes("is not paging") &&
      (entry.feedInfoInMarkdown.includes("started paging") ||
        entry.feedInfoInMarkdown.includes("started on-call policy"))
    );
  });
}

function waitingEntries(kind: RecordKindName): Array<StoredFeedEntry> {
  return feedEntries.filter((entry: StoredFeedEntry): boolean => {
    return (
      entry.recordKind === kind &&
      entry.recordId === recordIdOf(kind).toString() &&
      entry.feedInfoInMarkdown.includes("is not paging")
    );
  });
}

async function runOnCreateSuccess(
  run: OnCallDutyPolicyExecutionLog,
): Promise<void> {
  try {
    await (
      OnCallDutyPolicyExecutionLogService as unknown as {
        onCreateSuccess: (
          onCreate: unknown,
          item: OnCallDutyPolicyExecutionLog,
        ) => Promise<unknown>;
      }
    ).onCreateSuccess({ carryForward: null }, run);
  } finally {
    world.stopped = false;
  }
}

async function runOnUpdateStatus(
  run: OnCallDutyPolicyExecutionLog,
  status: OnCallDutyPolicyStatus,
  statusMessage: string,
): Promise<void> {
  run.status = status;
  run.statusMessage = statusMessage;

  await (
    OnCallDutyPolicyExecutionLogService as unknown as {
      onUpdateSuccess: (
        onUpdate: unknown,
        ids: Array<ObjectID>,
      ) => Promise<unknown>;
    }
  ).onUpdateSuccess(
    {
      updateBy: {
        data: { status: status, statusMessage: statusMessage },
      },
    },
    [run.id!],
  );
}

async function minutesPass(minutes: number): Promise<void> {
  for (let minute: number = 0; minute < minutes; minute++) {
    world.clock = new Date(world.clock.getTime() + MINUTE);

    try {
      await stuckJobTick();
    } finally {
      world.stopped = false;
    }

    await world.workerTickAfter(0);
  }
}

function readsOrder(order: number): (args: Array<unknown>) => boolean {
  return (args: Array<unknown>): boolean => {
    return (args[0] as { query?: { order?: number } }).query?.order === order;
  };
}

function createNewRun(
  kind: RecordKindName,
  overrides: Partial<OnCallDutyPolicyExecutionLog> = {},
): OnCallDutyPolicyExecutionLog {
  const run: OnCallDutyPolicyExecutionLog = assignRecordTrigger(
    world.newRun(),
    kind,
  );
  return Object.assign(run, overrides);
}

describe("REGRESSION: failed 'started' feed write on run creation across all 4 record kinds", () => {
  test.each(RECORD_KINDS)(
    "%s: a 'started' write that fails once still pages Level 1 immediately and gets the entry once (never duplicated on escalation)",
    async (kind: RecordKindName) => {
      feedPlan.failBeforeInsert = 1;
      const run: OnCallDutyPolicyExecutionLog = createNewRun(kind);

      await runOnCreateSuccess(run);

      // Paging was never stopped or delayed by the feed failure.
      expect(world.pagesSince(START)).toEqual(["Ana Lopez L1 @ 0"]);
      // Entry was recovered and written once.
      expect(startedEntries(kind)).toHaveLength(1);
      expect(startedEntries(kind)[0]!.feedInfoInMarkdown).toContain(
        "started paging.",
      );
      expect(startedEntries(kind)[0]!.postedAt).toEqual(START);

      // Later escalation ticks page Level 2 and Level 3 and never duplicate the started entry.
      await minutesPass(21);

      expect(startedEntries(kind)).toHaveLength(1);
      expect(world.pagesSince(START)).toEqual([
        "Ana Lopez L1 @ 0",
        "Bob Smith L2 @ 10",
        "Carl Diaz L2 @ 10",
        "Dana Kim L3 @ 20",
      ]);
      expect(world.hasAnybodyBeenPagedTwiceByARuleInAPass()).toBe(false);
    },
  );

  test.each(RECORD_KINDS)(
    "%s: a prolonged feed outage (both attempts in onCreateSuccess fail) still pages Level 1 immediately and recovers the entry once on the next worker tick",
    async (kind: RecordKindName) => {
      feedPlan.failBeforeInsert = 2;
      const run: OnCallDutyPolicyExecutionLog = createNewRun(kind);

      await runOnCreateSuccess(run);

      // Level 1 paged at minute 0 despite feed outage; entry is pending for worker.
      expect(world.pagesSince(START)).toEqual(["Ana Lopez L1 @ 0"]);
      expect(startedEntries(kind)).toHaveLength(0);

      // Next minute's ExecutePendingExecutions tick writes the started entry once.
      await minutesPass(1);

      expect(startedEntries(kind)).toHaveLength(1);
      expect(startedEntries(kind)[0]!.postedAt).toEqual(START);

      // Further ticks and escalations never duplicate it.
      await minutesPass(11);

      expect(startedEntries(kind)).toHaveLength(1);
      expect(world.pagesSince(START)).toEqual([
        "Ana Lopez L1 @ 0",
        "Bob Smith L2 @ 10",
        "Carl Diaz L2 @ 10",
      ]);
      expect(world.hasAnybodyBeenPagedTwiceByARuleInAPass()).toBe(false);
    },
  );

  test.each(RECORD_KINDS)(
    "%s: a write that lands in Postgres before throwing (dropped ACK) is never duplicated on retry",
    async (kind: RecordKindName) => {
      feedPlan.failAfterInsert = 1;
      const run: OnCallDutyPolicyExecutionLog = createNewRun(kind);

      await runOnCreateSuccess(run);
      await minutesPass(2);

      expect(startedEntries(kind)).toHaveLength(1);
      expect(world.pagesSince(START)).toEqual(["Ana Lopez L1 @ 0"]);
    },
  );

  test("a run whose feed write fails during create and is acknowledged before the next worker tick flushes its started entry before recording its end", async () => {
    feedPlan.failBeforeInsert = 2;
    const run: OnCallDutyPolicyExecutionLog = createNewRun("incident");

    await runOnCreateSuccess(run);
    expect(startedEntries("incident")).toHaveLength(0);

    // Run ends immediately (e.g. responder acknowledges 10 seconds later, before any worker tick).
    await runOnUpdateStatus(
      run,
      OnCallDutyPolicyStatus.Completed,
      "Stopped because incident is acknowledged or resolved.",
    );

    expect(startedEntries("incident")).toHaveLength(1);
    expect(feedEntries).toHaveLength(2);
    expect(feedEntries[0]!.feedInfoInMarkdown).toContain("started paging.");
    expect(feedEntries[1]!.feedInfoInMarkdown).toContain("stopped paging");
  });
});

describe("REGRESSION: server stops right after run row is inserted across all 4 record kinds", () => {
  test.each(RECORD_KINDS)(
    "%s: a run created just before its server stopped gets its 'started' entry once when its escalation is picked up",
    async (kind: RecordKindName) => {
      // Server inserts the run row (Scheduled) and immediately crashes before onCreateSuccess runs.
      const run: OnCallDutyPolicyExecutionLog = createNewRun(kind);
      expect(run.status).toBe(OnCallDutyPolicyStatus.Scheduled);
      expect(startedEntries(kind)).toHaveLength(0);
      expect(world.cache.size).toBe(0);

      // Before 5 minutes: still Scheduled, nothing paged or written yet.
      await minutesPass(4);
      expect(run.status).toBe(OnCallDutyPolicyStatus.Scheduled);
      expect(startedEntries(kind)).toHaveLength(0);
      expect(world.pagesSince(START)).toEqual([]);

      // Past 5 minutes: TimeoutStuckExecutions hands it over and ExecutePendingExecutions / OnCallEscalationAdvance pick it up.
      await minutesPass(12);

      expect(startedEntries(kind)).toHaveLength(1);
      expect(startedEntries(kind)[0]!.feedInfoInMarkdown).toContain(
        "started paging.",
      );
      expect(startedEntries(kind)[0]!.postedAt).toEqual(START);
      expect(world.pagesSince(START)).toEqual([
        "Ana Lopez L1 @ 6",
        "Bob Smith L2 @ 16",
        "Carl Diaz L2 @ 16",
      ]);
      expect(world.hasAnybodyBeenPagedTwiceByARuleInAPass()).toBe(false);
    },
  );

  test.each(RECORD_KINDS)(
    "%s: recovers the 'started' entry once even when Redis is completely unavailable during stuck-run handover",
    async (kind: RecordKindName) => {
      redisDown = true;
      createNewRun(kind);

      await minutesPass(7);

      expect(startedEntries(kind)).toHaveLength(1);
      expect(world.pagesSince(START)).toEqual(["Ana Lopez L1 @ 6"]);
      expect(world.hasAnybodyBeenPagedTwiceByARuleInAPass()).toBe(false);
    },
  );

  test.each(RECORD_KINDS)(
    "%s: a server that stops AFTER writing the 'started' entry and BEFORE Level 1 starts never writes a duplicate when picked up",
    async (kind: RecordKindName) => {
      const run: OnCallDutyPolicyExecutionLog = createNewRun(kind);
      world.crashAt(FailurePoint.ReadNextRule, { when: readsOrder(1) });

      await runOnCreateSuccess(run).catch(() => {
        return undefined;
      });

      // Started entry was written before the crash; run is still Scheduled.
      expect(run.status).toBe(OnCallDutyPolicyStatus.Scheduled);
      expect(startedEntries(kind)).toHaveLength(1);

      await minutesPass(16);

      // Still exactly one started entry, and Level 1 & Level 2 paged once each.
      expect(startedEntries(kind)).toHaveLength(1);
      expect(world.pagesSince(START)).toEqual([
        "Ana Lopez L1 @ 6",
        "Bob Smith L2 @ 16",
        "Carl Diaz L2 @ 16",
      ]);
      expect(world.hasAnybodyBeenPagedTwiceByARuleInAPass()).toBe(false);
    },
  );

  test("a run whose server stopped before onCreateSuccess and whose record is acknowledged before handover still gets its 'started' entry once before ending", async () => {
    const run: OnCallDutyPolicyExecutionLog = createNewRun("incident");
    world.isRecordAcknowledged = true;

    await minutesPass(6);

    expect(run.status).toBe(OnCallDutyPolicyStatus.Completed);
    expect(world.pagesSince(START)).toEqual([]);
    expect(startedEntries("incident")).toHaveLength(1);
  });
});

describe("REGRESSION: held / waiting runs preserve waiting and started entries cleanly without duplication", () => {
  test.each(RECORD_KINDS)(
    "%s: a waiting run whose 'waiting' write fails once recovers it once on the worker tick, and its 'started' write failing once recovers once too",
    async (kind: RecordKindName) => {
      feedPlan.failBeforeInsert = 1;
      const run: OnCallDutyPolicyExecutionLog = createNewRun(kind, {
        status: OnCallDutyPolicyStatus.Waiting,
        statusMessage: WORKING_HOURS_MESSAGE,
        pagingStartsAt: new Date(START.getTime() + 5 * MINUTE),
      });

      await runOnCreateSuccess(run);
      expect(waitingEntries(kind)).toHaveLength(0);
      expect(world.pagesSince(START)).toEqual([]);

      // Minute 1: worker recovers the waiting entry once.
      await minutesPass(1);
      expect(waitingEntries(kind)).toHaveLength(1);
      expect(waitingEntries(kind)[0]!.feedInfoInMarkdown).toContain(
        WORKING_HOURS_MESSAGE,
      );
      expect(startedEntries(kind)).toHaveLength(0);

      // Minutes 2-4: no duplicate waiting entries.
      await minutesPass(3);
      expect(waitingEntries(kind)).toHaveLength(1);

      // Minute 5: hold ends; fail the "started" write twice so worker must retry it on minute 6.
      feedPlan.failBeforeInsert = 2;
      await minutesPass(1);

      // Level 1 still paged immediately at minute 5!
      expect(world.pagesSince(START)).toEqual(["Ana Lopez L1 @ 5"]);
      expect(startedEntries(kind)).toHaveLength(0);

      // Minute 6: worker recovers the "started" entry once; waiting entry stays untouched.
      await minutesPass(1);
      expect(waitingEntries(kind)).toHaveLength(1);
      expect(startedEntries(kind)).toHaveLength(1);
      expect(startedEntries(kind)[0]!.feedInfoInMarkdown).toContain(
        "started paging.",
      );

      // Further ticks never duplicate either entry.
      await minutesPass(10);
      expect(waitingEntries(kind)).toHaveLength(1);
      expect(startedEntries(kind)).toHaveLength(1);
      expect(world.pagesSince(START)).toEqual([
        "Ana Lopez L1 @ 5",
        "Bob Smith L2 @ 15",
        "Carl Diaz L2 @ 15",
      ]);
      expect(world.hasAnybodyBeenPagedTwiceByARuleInAPass()).toBe(false);
    },
  );

  test.each(RECORD_KINDS)(
    "%s: a waiting run whose server stopped right after claimWaitingRun (before writing 'started') gets its 'started' entry once (including early reason) when picked up",
    async (kind: RecordKindName) => {
      const run: OnCallDutyPolicyExecutionLog = createNewRun(kind, {
        status: OnCallDutyPolicyStatus.Waiting,
        statusMessage: WORKING_HOURS_MESSAGE,
        pagingStartsAt: new Date(START.getTime() + 60 * MINUTE),
      });

      // Normal create wrote the waiting entry.
      await runOnCreateSuccess(run);
      expect(waitingEntries(kind)).toHaveLength(1);
      expect(startedEntries(kind)).toHaveLength(0);

      // Simulate server claiming Waiting -> Started early at minute 2 and crashing BEFORE writing the "started" feed entry.
      world.clock = new Date(START.getTime() + 2 * MINUTE);
      run.status = OnCallDutyPolicyStatus.Started;
      run.pagingStartsAt = new Date(world.clock);
      run.pagingStartedEarlyReason = STARTED_EARLY_REASON;

      // Past 5 minutes from the new pagingStartsAt (minute 2 + 6 = minute 8): stuck sweep hands over & escalation picks up.
      await minutesPass(7);

      expect(waitingEntries(kind)).toHaveLength(1);
      expect(startedEntries(kind)).toHaveLength(1);
      expect(startedEntries(kind)[0]!.feedInfoInMarkdown).toContain(
        `started paging early. ${STARTED_EARLY_REASON}`,
      );
      expect(world.pagesSince(START)).toEqual(["Ana Lopez L1 @ 8"]);
      expect(world.hasAnybodyBeenPagedTwiceByARuleInAPass()).toBe(false);
    },
  );

  test.each(RECORD_KINDS)(
    "%s: a waiting run whose server stopped right after INSERT (before onCreateSuccess) gets its 'waiting' entry once when OnCallPoliciesStart takes over",
    async (kind: RecordKindName) => {
      const run: OnCallDutyPolicyExecutionLog = createNewRun(kind, {
        status: OnCallDutyPolicyStatus.Waiting,
        statusMessage: WORKING_HOURS_MESSAGE,
        pagingStartsAt: new Date(START.getTime() + 60 * MINUTE),
      });
      // Server stopped before onCreateSuccess ran: no waiting entry yet.
      expect(waitingEntries(kind)).toHaveLength(0);

      // Record's follow-up take-over runs OnCallPoliciesStart.claim (mark already set -> startedBefore = true).
      await OnCallPoliciesStart.claim({
        claim: async (): Promise<boolean> => {
          return false;
        },
        record: startRecordOf(kind),
        logAttributes: {},
      });

      expect(waitingEntries(kind)).toHaveLength(1);
      expect(waitingEntries(kind)[0]!.feedInfoInMarkdown).toContain(
        WORKING_HOURS_MESSAGE,
      );

      // A second take-over retry never duplicates the waiting entry.
      await OnCallPoliciesStart.claim({
        claim: async (): Promise<boolean> => {
          return false;
        },
        record: startRecordOf(kind),
        logAttributes: {},
      });

      expect(waitingEntries(kind)).toHaveLength(1);
      expect(run.status).toBe(OnCallDutyPolicyStatus.Waiting);
    },
  );
});

describe("multiple runs of the same policy and persistent feed failures", () => {
  test("a second run of the same policy on the same record is not fooled by the first run's earlier 'started' entry", async () => {
    const firstRun: OnCallDutyPolicyExecutionLog = createNewRun("incident");
    await runOnCreateSuccess(firstRun);
    expect(startedEntries("incident")).toHaveLength(1);

    // First run completes.
    firstRun.status = OnCallDutyPolicyStatus.Completed;

    // 10 minutes later, a workflow starts the same policy again, and its server crashes right after INSERT.
    world.clock = new Date(START.getTime() + 10 * MINUTE);
    const secondRun: OnCallDutyPolicyExecutionLog = createNewRun("incident", {
      id: ObjectID.generate(),
      createdAt: new Date(world.clock),
      triggeredByWorkflowName: "Escalate P1",
    });
    expect(secondRun.status).toBe(OnCallDutyPolicyStatus.Scheduled);

    // 6 minutes later, stuck-run sweep hands secondRun over and escalation picks it up.
    await minutesPass(6);

    expect(startedEntries("incident")).toHaveLength(2);
    expect(startedEntries("incident")[1]!.feedInfoInMarkdown).toContain(
      "Workflow **Escalate P1** started on-call policy",
    );
  });

  test("a permanently failing feed never blocks paging, never ends the run in Error, and stops retrying after max tries", async () => {
    feedPlan.failAlways = true;
    const run: OnCallDutyPolicyExecutionLog = createNewRun("incident");

    await runOnCreateSuccess(run);
    expect(world.pagesSince(START)).toEqual(["Ana Lopez L1 @ 0"]);

    // Run through 25 minutes: all 3 levels page on time, never Error, and retries stop after max tries.
    await minutesPass(25);

    expect(world.pagesSince(START)).toEqual([
      "Ana Lopez L1 @ 0",
      "Bob Smith L2 @ 10",
      "Carl Diaz L2 @ 10",
      "Dana Kim L3 @ 20",
    ]);
    expect(world.runStatuses.includes(OnCallDutyPolicyStatus.Error)).toBe(
      false,
    );
    expect(world.hasAnybodyBeenPagedTwiceByARuleInAPass()).toBe(false);

    // Initial write + immediate retry + (ON_CALL_RUN_STARTED_FEED_MAX_TRIES - 1) worker ticks, then forgotten.
    expect(feedWriteAttempts).toBe(ON_CALL_RUN_STARTED_FEED_MAX_TRIES + 1);
  });
});
