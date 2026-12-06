import Project from "Common/Models/DatabaseModels/Project";
import Runner, {
  RunnerConnectionStatus,
} from "Common/Models/DatabaseModels/Runner";
import RunnerOwnerTeam from "Common/Models/DatabaseModels/RunnerOwnerTeam";
import RunnerOwnerUser from "Common/Models/DatabaseModels/RunnerOwnerUser";
import User from "Common/Models/DatabaseModels/User";
import DatabaseConfig from "Common/Server/DatabaseConfig";
import ProjectService from "Common/Server/Services/ProjectService";
import RunnerOwnerTeamService from "Common/Server/Services/RunnerOwnerTeamService";
import RunnerOwnerUserService from "Common/Server/Services/RunnerOwnerUserService";
import RunnerService from "Common/Server/Services/RunnerService";
import TeamMemberService from "Common/Server/Services/TeamMemberService";
import UserNotificationSettingService from "Common/Server/Services/UserNotificationSettingService";
import ServerProducts from "Common/Server/Utils/ServerProducts/ServerProducts";
import ReceivingCoverage from "Common/Server/Utils/Telemetry/ReceivingCoverage";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import { JSONObject } from "Common/Types/JSON";
import NotificationSettingEventType from "Common/Types/NotificationSetting/NotificationSettingEventType";
import ObjectID from "Common/Types/ObjectID";
import ProductKey from "Common/Types/Product/ProductKey";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * Workers Runner:UpdateLiveStatus (OneUptime issue #12963): every minute,
 * Runner.connectionStatus aged out, and a project Runner's owners told once
 * when it goes offline and once when it is back.
 *
 * The real job runs minute by minute on the real rules
 * (Types/Runner/RunnerOfflineEpisode) and the real words
 * (RunnerConnectionNotification), with the Runners' table, the owner
 * tables and the project's owners stood in for, and what each person is
 * sent recorded. The downtime grace is stood in for too, so a test says
 * when OneUptime was just restarted.
 */

type CronHandler = () => Promise<void>;

interface CapturedJob {
  options: { schedule: string; runOnStartup: boolean };
  handler: CronHandler;
}

const mockCapturedJobs: Record<string, CapturedJob> = {};

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (
        jobName: string,
        options: { schedule: string; runOnStartup: boolean },
        runFunction: CronHandler,
      ): void => {
        mockCapturedJobs[jobName] = { options, handler: runFunction };
      },
    ),
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

// The downtime grace, as a test sets it: whether this minute may mark a Runner offline.
const mockGrace: {
  canMark: boolean;
  constructedWith: Array<Array<unknown>>;
} = {
  canMark: true,
  constructedWith: [],
};

jest.mock(
  "../../../../FeatureSet/Workers/Utils/ProbeConnectionDowntimeGrace",
  () => {
    return {
      __esModule: true,
      default: class {
        public constructor(...args: Array<unknown>) {
          mockGrace.constructedWith.push(args);
        }

        public canMarkProbesDisconnected(): Promise<boolean> {
          return Promise.resolve(mockGrace.canMark);
        }
      },
    };
  },
);

import {
  RUNNER_DOWNTIME_GRACE_NAMESPACE,
  RUNNER_LIVE_STATUS_JOB_NAME,
  RunnerLiveStatusRun,
  updateRunnerLiveStatus,
} from "../../../../FeatureSet/Workers/Jobs/Runner/UpdateLiveStatus";

const MINUTE: number = 60 * 1000;
const START: Date = new Date("2026-12-04T08:00:00.000Z");
const HOME: string = "https://oneuptime.example.com";
const EVENT: NotificationSettingEventType =
  NotificationSettingEventType.SEND_RUNNER_STATUS_CHANGED_OWNER_NOTIFICATION;

// ---------- The world: Runners, owners, teams and projects ----------

interface RunnerRow {
  id: ObjectID;
  projectId: ObjectID | null;
  projectName: string;
  name: string;
  description: string | null;
  isGlobalRunner: boolean;
  lastAlive: Date | null;
  connectionStatus: RunnerConnectionStatus | null;
  markedOfflineAt: Date | null;
}

interface Sent {
  userId: string;
  projectId: string;
  eventType: NotificationSettingEventType;
  subject: string;
  templateType: EmailTemplateType | undefined;
  vars: JSONObject;
  sms: string;
  hasWhatsApp: boolean;
}

interface World {
  runners: Array<RunnerRow>;
  ownerUsers: Map<string, Array<User>>;
  ownerTeams: Map<string, Array<ObjectID>>;
  teamMembers: Map<string, Array<User>>;
  projectOwners: Map<string, Array<User>>;
  sent: Array<Sent>;
  seeded: Array<string>;
  failsFor: Set<string>;
  // Runners another run takes first: their compare-and-set loses.
  takenByAnotherRun: Set<string>;
  // What happens to a Runner between its read and a write to it.
  beforeWrite: ((row: RunnerRow) => void) | null;
  isRunnerWorkOff: boolean;
}

let world: World;
let clock: Date = START;
let count: number = 0;

function newWorld(): World {
  return {
    runners: [],
    ownerUsers: new Map(),
    ownerTeams: new Map(),
    teamMembers: new Map(),
    projectOwners: new Map(),
    sent: [],
    seeded: [],
    failsFor: new Set(),
    takenByAnotherRun: new Set(),
    beforeWrite: null,
    isRunnerWorkOff: false,
  };
}

function nextId(prefix: string): ObjectID {
  count++;
  return new ObjectID(
    `${prefix}-0000-4000-8000-${count.toString().padStart(12, "0")}`,
  );
}

function person(name: string): User {
  const user: User = new User();
  user.id = nextId("11111111");
  user.name = name as never;
  return user;
}

function project(owners: Array<User>): ObjectID {
  const projectId: ObjectID = nextId("22222222");
  world.projectOwners.set(projectId.toString(), owners);
  return projectId;
}

function addRunner(data: Partial<RunnerRow>): RunnerRow {
  const row: RunnerRow = {
    id: nextId("33333333"),
    projectId: null,
    projectName: "Acme Production",
    name: `runner-${count}`,
    description: "Runs the office runbooks",
    isGlobalRunner: false,
    lastAlive: new Date(clock.getTime() - 30 * 1000),
    connectionStatus: RunnerConnectionStatus.Connected,
    markedOfflineAt: null,
    ...data,
  };

  world.runners.push(row);
  return row;
}

function ownedBy(
  runner: RunnerRow,
  users: Array<User>,
  teams?: Array<ObjectID>,
): void {
  world.ownerUsers.set(runner.id.toString(), users);
  world.ownerTeams.set(runner.id.toString(), teams || []);
}

function team(members: Array<User>): ObjectID {
  const teamId: ObjectID = nextId("44444444");
  world.teamMembers.set(teamId.toString(), members);
  return teamId;
}

// The Runner heartbeats now, as RunnerService.heartbeat writes it.
function heartbeat(runner: RunnerRow): void {
  runner.lastAlive = new Date(clock.getTime());
  runner.connectionStatus = RunnerConnectionStatus.Connected;
}

function asModel(row: RunnerRow): Runner {
  const runner: Runner = new Runner();
  runner.id = row.id;
  runner.name = row.name;

  if (row.description) {
    runner.description = row.description;
  }

  if (row.projectId) {
    runner.projectId = row.projectId;
    const owner: Project = new Project();
    owner.name = row.projectName;
    runner.project = owner;
  }

  runner.isGlobalRunner = row.isGlobalRunner;

  if (row.lastAlive) {
    runner.lastAlive = row.lastAlive;
  }

  if (row.connectionStatus) {
    runner.connectionStatus = row.connectionStatus;
  }

  if (row.markedOfflineAt) {
    runner.markedOfflineAt = row.markedOfflineAt;
  }

  return runner;
}

/*
 * Whether a value meets a query's filter: a plain value is equal; a
 * QueryHelper filter (a TypeORM Raw) is read from the SQL it writes.
 */
function meets(filter: unknown, value: unknown): boolean {
  const getSql: ((alias: string) => string) | undefined = (
    filter as { getSql?: (alias: string) => string } | null
  )?.getSql;

  if (typeof getSql !== "function") {
    return value === filter;
  }

  const sql: string = getSql("c");
  const parameters: JSONObject =
    (filter as { objectLiteralParameters?: JSONObject })
      .objectLiteralParameters || {};
  const read: (raw: unknown) => number | string | null = (
    raw: unknown,
  ): number | string | null => {
    if (raw === null || raw === undefined) {
      return null;
    }

    if (raw instanceof Date) {
      return raw.getTime();
    }

    return raw instanceof ObjectID ? raw.toString() : (raw as string);
  };
  const parameter: (name: string) => number | string | null = (
    name: string,
  ): number | string | null => {
    return read(parameters[name]);
  };
  const actual: number | string | null = read(value);

  if (sql === "(c IS NULL)") {
    return actual === null;
  }

  if (sql === "(c IS NOT NULL)") {
    return actual !== null;
  }

  let match: RegExpMatchArray | null = sql.match(
    /^\(c >= :(\w+) and c <= :(\w+)\)$/,
  );

  if (match) {
    return (
      actual !== null &&
      actual >= parameter(match[1]!)! &&
      actual <= parameter(match[2]!)!
    );
  }

  match = sql.match(/^\(c <= :(\w+)\)$/);

  if (match) {
    return actual !== null && actual <= parameter(match[1]!)!;
  }

  match = sql.match(/^\(c > :(\w+)\)$/);

  if (match) {
    return actual !== null && actual > parameter(match[1]!)!;
  }

  throw new Error(`A filter this test does not read: ${sql}`);
}

function rowValue(row: RunnerRow, column: string): unknown {
  if (column === "_id") {
    return row.id.toString();
  }

  return (row as unknown as Record<string, unknown>)[column];
}

function standWorld(): void {
  jest.spyOn(RunnerService, "findBy").mockImplementation((async (input: {
    query: JSONObject;
    limit: number;
  }): Promise<Array<Runner>> => {
    return world.runners
      .filter((row: RunnerRow): boolean => {
        return Object.keys(input.query).every((column: string): boolean => {
          return meets(input.query[column], rowValue(row, column));
        });
      })
      .sort((a: RunnerRow, b: RunnerRow): number => {
        return a.id.toString() < b.id.toString() ? -1 : 1;
      })
      .slice(0, input.limit)
      .map(asModel);
  }) as never);

  jest
    .spyOn(RunnerService, "compareAndSetColumnsByIdWithoutHooks")
    .mockImplementation((async (input: {
      id: ObjectID;
      data: JSONObject;
      expectedData: JSONObject;
    }): Promise<boolean> => {
      const row: RunnerRow | undefined = world.runners.find(
        (candidate: RunnerRow): boolean => {
          return candidate.id.toString() === input.id.toString();
        },
      );

      if (!row || world.takenByAnotherRun.has(row.id.toString())) {
        return false;
      }

      if (world.beforeWrite) {
        world.beforeWrite(row);
      }

      const isStill: boolean = Object.keys(input.expectedData).every(
        (column: string): boolean => {
          const expected: unknown = input.expectedData[column] ?? null;
          const actual: unknown = rowValue(row, column) ?? null;

          if (expected instanceof Date || actual instanceof Date) {
            return (
              expected instanceof Date &&
              actual instanceof Date &&
              expected.getTime() === actual.getTime()
            );
          }

          return expected === actual;
        },
      );

      if (!isStill) {
        return false;
      }

      for (const column of Object.keys(input.data)) {
        (row as unknown as Record<string, unknown>)[column] =
          input.data[column] ?? null;
      }

      return true;
    }) as never);

  jest
    .spyOn(RunnerOwnerUserService, "findBy")
    .mockImplementation((async (input: {
      query: JSONObject;
    }): Promise<Array<RunnerOwnerUser>> => {
      return (world.ownerUsers.get(String(input.query["runnerId"])) || []).map(
        (user: User): RunnerOwnerUser => {
          const owner: RunnerOwnerUser = new RunnerOwnerUser();
          owner.user = user;
          return owner;
        },
      );
    }) as never);

  jest
    .spyOn(RunnerOwnerTeamService, "findBy")
    .mockImplementation((async (input: {
      query: JSONObject;
    }): Promise<Array<RunnerOwnerTeam>> => {
      return (world.ownerTeams.get(String(input.query["runnerId"])) || []).map(
        (teamId: ObjectID): RunnerOwnerTeam => {
          const owner: RunnerOwnerTeam = new RunnerOwnerTeam();
          owner.teamId = teamId;
          return owner;
        },
      );
    }) as never);

  jest.spyOn(TeamMemberService, "getUsersInTeams").mockImplementation((async (
    teamIds: Array<ObjectID>,
  ): Promise<Array<User>> => {
    return teamIds.flatMap((teamId: ObjectID): Array<User> => {
      return world.teamMembers.get(teamId.toString()) || [];
    });
  }) as never);

  jest.spyOn(ProjectService, "getOwners").mockImplementation((async (
    projectId: ObjectID,
  ): Promise<Array<User>> => {
    return world.projectOwners.get(projectId.toString()) || [];
  }) as never);

  jest
    .spyOn(UserNotificationSettingService, "ensureSettingExistsForUser")
    .mockImplementation((async (input: {
      userId: ObjectID;
      eventType: NotificationSettingEventType;
    }): Promise<void> => {
      world.seeded.push(`${input.userId.toString()}|${input.eventType}`);
    }) as never);

  jest
    .spyOn(UserNotificationSettingService, "sendUserNotification")
    .mockImplementation((async (input: {
      userId: ObjectID;
      projectId: ObjectID;
      eventType: NotificationSettingEventType;
      emailEnvelope: {
        subject: string;
        templateType?: EmailTemplateType;
        vars: JSONObject;
      };
      smsMessage: { message: string };
      whatsAppMessage?: unknown;
    }): Promise<void> => {
      if (world.failsFor.has(input.userId.toString())) {
        throw new Error("The mail server refused.");
      }

      world.sent.push({
        userId: input.userId.toString(),
        projectId: input.projectId.toString(),
        eventType: input.eventType,
        subject: input.emailEnvelope.subject,
        templateType: input.emailEnvelope.templateType,
        vars: input.emailEnvelope.vars,
        sms: input.smsMessage.message,
        hasWhatsApp: input.whatsAppMessage !== undefined,
      });
    }) as never);

  jest
    .spyOn(DatabaseConfig, "getDashboardUrl")
    .mockResolvedValue(URL.fromString(`${HOME}/dashboard`));

  // With no gap in what OneUptime received: exactly the window ago.
  jest
    .spyOn(ReceivingCoverage, "getSilenceCutoff")
    .mockImplementation((async (data: {
      silenceInMinutes: number;
      now?: Date;
    }): Promise<Date> => {
      const now: Date = data.now || clock;
      return new Date(now.getTime() - data.silenceInMinutes * MINUTE);
    }) as never);

  jest
    .spyOn(ServerProducts, "getOffProductOfServerWorkTable")
    .mockImplementation((async (): Promise<unknown> => {
      return world.isRunnerWorkOff
        ? { product: ProductKey.Runbooks, reason: "switched-off" }
        : null;
    }) as never);
}

// One minute's run.
async function tick(): Promise<RunnerLiveStatusRun> {
  return await updateRunnerLiveStatus({ now: new Date(clock.getTime()) });
}

/*
 * Minute by minute from the clock: before each look, each Runner in
 * `beating` heartbeats when `beatsAt` says so.
 */
async function minutes(
  count: number,
  beating: Array<{ runner: RunnerRow; beatsAt: (minute: number) => boolean }>,
  canMarkAt?: (minute: number) => boolean,
): Promise<void> {
  for (let minute: number = 0; minute < count; minute++) {
    clock = new Date(clock.getTime() + MINUTE);

    for (const entry of beating) {
      if (entry.beatsAt(minute)) {
        heartbeat(entry.runner);
      }
    }

    mockGrace.canMark = canMarkAt ? canMarkAt(minute) : true;
    await tick();
  }
}

function sentTo(user: User): Array<Sent> {
  return world.sent.filter((sent: Sent): boolean => {
    return sent.userId === user.id!.toString();
  });
}

function subjects(user: User): Array<string> {
  return sentTo(user).map((sent: Sent): string => {
    return sent.subject;
  });
}

beforeEach(() => {
  world = newWorld();
  clock = START;
  mockGrace.canMark = true;
  standWorld();
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
    return new Date(clock.getTime());
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the job", () => {
  test("runs every minute, not on startup, with a grace of its own the length of the alive window", () => {
    expect(mockCapturedJobs[RUNNER_LIVE_STATUS_JOB_NAME]?.options).toEqual({
      schedule: EVERY_MINUTE,
      runOnStartup: false,
    });
    expect(RUNNER_LIVE_STATUS_JOB_NAME).toBe("Runner:UpdateLiveStatus");
    expect(mockGrace.constructedWith).toEqual([
      [5, RUNNER_DOWNTIME_GRACE_NAMESPACE],
    ]);
    expect(RUNNER_DOWNTIME_GRACE_NAMESPACE).not.toBe("probe-connection-status");
  });

  test("measures silence in the time OneUptime was receiving", async () => {
    await tick();

    expect(ReceivingCoverage.getSilenceCutoff).toHaveBeenCalledWith({
      silenceInMinutes: 5,
      now: clock,
    });
  });
});

describe("Runner.connectionStatus", () => {
  test("reads Disconnected for a Runner whose last heartbeat is older than the alive window", async () => {
    const projectId: ObjectID = project([person("Owner")]);
    const silent: RunnerRow = addRunner({
      projectId,
      lastAlive: new Date(clock.getTime() - 6 * MINUTE),
    });
    const alive: RunnerRow = addRunner({
      projectId,
      lastAlive: new Date(clock.getTime() - MINUTE),
    });

    const run: RunnerLiveStatusRun = await tick();

    expect(silent.connectionStatus).toBe(RunnerConnectionStatus.Disconnected);
    expect(alive.connectionStatus).toBe(RunnerConnectionStatus.Connected);
    expect(run.markedDisconnected).toBe(1);
  });

  test("is never written Connected: a Runner that signed off stays signed off until it heartbeats", async () => {
    const signedOff: RunnerRow = addRunner({
      projectId: project([]),
      lastAlive: new Date(clock.getTime() - MINUTE),
      connectionStatus: RunnerConnectionStatus.Disconnected,
    });

    await tick();

    expect(signedOff.connectionStatus).toBe(
      RunnerConnectionStatus.Disconnected,
    );
  });

  test("is not aged out in the grace after OneUptime's own downtime", async () => {
    const silent: RunnerRow = addRunner({
      projectId: project([]),
      lastAlive: new Date(clock.getTime() - 10 * MINUTE),
    });

    mockGrace.canMark = false;
    await tick();

    expect(silent.connectionStatus).toBe(RunnerConnectionStatus.Connected);
  });

  test("a heartbeat that lands between the read and the write keeps it Connected", async () => {
    const runner: RunnerRow = addRunner({
      projectId: project([]),
      lastAlive: new Date(clock.getTime() - 10 * MINUTE),
    });

    world.beforeWrite = (row: RunnerRow): void => {
      heartbeat(row);
    };

    await tick();

    expect(runner.connectionStatus).toBe(RunnerConnectionStatus.Connected);
  });
});

describe("a project Runner's owners", () => {
  test("are told once when it is silent for five minutes, and once when it is back", async () => {
    const alice: User = person("Alice");
    const runner: RunnerRow = addRunner({
      projectId: project([person("Project owner")]),
      name: "office-runner",
    });
    ownedBy(runner, [alice]);

    await minutes(60, [
      {
        runner,
        beatsAt: (minute: number): boolean => {
          // Stopped from minute 10 to minute 17.
          return minute < 10 || minute >= 17;
        },
      },
    ]);

    expect(subjects(alice)).toEqual([
      "[Runner Offline] office-runner",
      "[Runner Back Online] office-runner",
    ]);

    const [offline, back] = sentTo(alice);

    expect(offline!.eventType).toBe(EVENT);
    expect(offline!.templateType).toBe(
      EmailTemplateType.RunnerConnectionStatusChange,
    );
    expect(offline!.vars).toMatchObject({
      runnerName: "office-runner",
      runnerStatus: "Offline",
      isOffline: "true",
      isOwner: "true",
      projectName: "Acme Production",
      viewRunnerLink: `${HOME}/dashboard/${runner.projectId!.toString()}/runbooks/runners/${runner.id.toString()}`,
    });
    expect(back!.vars["runnerStatus"]).toBe("Online");
    expect(back!.vars["isOffline"]).toBeUndefined();
    // No WhatsApp: no approved template says this.
    expect(offline!.hasWhatsApp).toBe(false);
    // Seeded on by email first, for one who joined before the setting existed.
    expect(world.seeded).toContain(`${alice.id!.toString()}|${EVENT}`);
    expect(runner.markedOfflineAt).toBeNull();
  });

  test("a Runner that keeps dropping out tells them once, and once more when it stays back", async () => {
    const alice: User = person("Alice");
    const runner: RunnerRow = addRunner({
      projectId: project([]),
      name: "flaky-runner",
    });
    ownedBy(runner, [alice]);

    await minutes(120, [
      {
        runner,
        beatsAt: (minute: number): boolean => {
          if (minute < 10 || minute >= 70) {
            return true;
          }

          // One heartbeat in seven minutes.
          return minute % 7 === 0;
        },
      },
    ]);

    expect(subjects(alice)).toEqual([
      "[Runner Offline] flaky-runner",
      "[Runner Back Online] flaky-runner",
    ]);
  });

  test("a OneUptime restart shorter than the grace tells nobody", async () => {
    const alice: User = person("Alice");
    const runner: RunnerRow = addRunner({ projectId: project([]) });
    ownedBy(runner, [alice]);

    // OneUptime is down from minute 10 to 18; the grace runs five minutes after.
    await minutes(
      40,
      [
        {
          runner,
          beatsAt: (minute: number): boolean => {
            return minute < 10 || minute >= 18;
          },
        },
      ],
      (minute: number): boolean => {
        return minute < 10 || minute >= 23;
      },
    );

    expect(world.sent).toEqual([]);
    expect(runner.markedOfflineAt).toBeNull();
  });

  test("its owner teams' members are told, each once", async () => {
    const alice: User = person("Alice");
    const bob: User = person("Bob");
    const runner: RunnerRow = addRunner({
      projectId: project([]),
      lastAlive: new Date(clock.getTime() - 6 * MINUTE),
    });
    ownedBy(runner, [alice], [team([alice, bob])]);

    await tick();

    expect(sentTo(alice)).toHaveLength(1);
    expect(sentTo(bob)).toHaveLength(1);
  });

  test("with no owners, the project's owners are told, as owners of the project", async () => {
    const carol: User = person("Carol");
    const runner: RunnerRow = addRunner({
      projectId: project([carol]),
      lastAlive: new Date(clock.getTime() - 6 * MINUTE),
    });

    await tick();

    expect(sentTo(carol)).toHaveLength(1);
    expect(sentTo(carol)[0]!.vars["isOwner"]).toBeUndefined();
    expect(runner.markedOfflineAt).not.toBeNull();
  });

  test("one owner whose send fails costs only themselves", async () => {
    const alice: User = person("Alice");
    const bob: User = person("Bob");
    const runner: RunnerRow = addRunner({
      projectId: project([]),
      lastAlive: new Date(clock.getTime() - 6 * MINUTE),
    });
    ownedBy(runner, [alice, bob]);
    world.failsFor.add(alice.id!.toString());

    await tick();

    expect(sentTo(bob)).toHaveLength(1);
  });

  test("of two runs at once, only the one that marks the Runner tells", async () => {
    const alice: User = person("Alice");
    const runner: RunnerRow = addRunner({
      projectId: project([]),
      lastAlive: new Date(clock.getTime() - 6 * MINUTE),
    });
    ownedBy(runner, [alice]);
    world.takenByAnotherRun.add(runner.id.toString());

    await tick();

    expect(world.sent).toEqual([]);
  });

  test("a Runner that went silent before the lookback is not told of when first read", async () => {
    const alice: User = person("Alice");
    const runner: RunnerRow = addRunner({
      projectId: project([]),
      lastAlive: new Date(clock.getTime() - 25 * 60 * MINUTE),
    });
    ownedBy(runner, [alice]);

    await tick();

    expect(world.sent).toEqual([]);
    expect(runner.markedOfflineAt).toBeNull();
    // Its status says the truth all the same.
    expect(runner.connectionStatus).toBe(RunnerConnectionStatus.Disconnected);
  });

  test("a Runner that never heartbeated is a setup step, never offline", async () => {
    const alice: User = person("Alice");
    const runner: RunnerRow = addRunner({
      projectId: project([]),
      lastAlive: null,
      connectionStatus: RunnerConnectionStatus.Disconnected,
    });
    ownedBy(runner, [alice]);

    await minutes(10, []);

    expect(world.sent).toEqual([]);
    expect(runner.markedOfflineAt).toBeNull();
  });

  test("nobody is told while Runbooks and Code are both switched off", async () => {
    const alice: User = person("Alice");
    const runner: RunnerRow = addRunner({
      projectId: project([]),
      lastAlive: new Date(clock.getTime() - 6 * MINUTE),
    });
    ownedBy(runner, [alice]);
    world.isRunnerWorkOff = true;

    const run: RunnerLiveStatusRun = await tick();

    expect(run.isRunnerWorkOff).toBe(true);
    expect(world.sent).toEqual([]);
    expect(runner.markedOfflineAt).toBeNull();
  });
});

describe("a global Runner", () => {
  test("is marked offline when silent, however long ago, and nobody is sent a notice; its mark goes when it is back", async () => {
    const runner: RunnerRow = addRunner({
      isGlobalRunner: true,
      projectId: null,
      lastAlive: new Date(clock.getTime() - 90 * 24 * 60 * MINUTE),
    });

    await tick();

    expect(runner.markedOfflineAt?.getTime()).toBe(clock.getTime());
    expect(world.sent).toEqual([]);

    await minutes(7, [
      {
        runner,
        beatsAt: (): boolean => {
          return true;
        },
      },
    ]);

    expect(runner.markedOfflineAt).toBeNull();
    expect(world.sent).toEqual([]);
  });

  test("stopped for six minutes, its mark lasts through a five-minute look", async () => {
    const runner: RunnerRow = addRunner({
      isGlobalRunner: true,
      projectId: null,
    });
    const marks: Array<boolean> = [];

    for (let minute: number = 0; minute < 40; minute++) {
      clock = new Date(clock.getTime() + MINUTE);

      if (minute < 10 || minute >= 16) {
        heartbeat(runner);
      }

      await tick();
      marks.push(runner.markedOfflineAt !== null);
    }

    const markedMinutes: number = marks.filter((isMarked: boolean) => {
      return isMarked;
    }).length;

    expect(markedMinutes).toBeGreaterThanOrEqual(5);
    expect(marks[marks.length - 1]).toBe(false);
  });
});
