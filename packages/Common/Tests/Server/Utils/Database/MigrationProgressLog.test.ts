import ConfigLogLevel from "../../../../Server/Types/ConfigLogLevel";
import logger from "../../../../Server/Utils/Logger";
import MigrationProgressLog, {
  boundedLockWaitDescriber,
  formatMigrationDuration,
  MIGRATION_HEARTBEAT_INTERVAL_MS,
  MigrationKind,
} from "../../../../Server/Utils/Database/MigrationProgressLog";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock } from "jest-mock";
import { messageOfPrintedLine } from "../../../Helpers/PrintedLogLine";

/*
 * What an upgrade says of its migrations, whatever LOG_LEVEL says (#12884):
 * each one as it starts and is done, with its place and how long it took,
 * and every 30 seconds while one runs longer, whether it waits for a lock.
 * The console is what `docker compose logs app` shows.
 */

let nowMs: number = 0;
let printed: Array<string> = [];

/*
 * The logs progressLog made, stopped after each test: a migration a test
 * leaves running would still be in progress for the next (getInProgress).
 */
const made: Array<MigrationProgressLog> = [];

// What the console prints, after the time and level each line starts with.
function capture(line: unknown): void {
  printed.push(messageOfPrintedLine(line));
}

function setLevel(level: ConfigLogLevel): void {
  jest.spyOn(logger, "getLogLevel").mockReturnValue(level);
}

function progressLog(
  options: {
    total?: number | null;
    describeWait?: () => Promise<string | null>;
  } = {},
): MigrationProgressLog {
  const log: MigrationProgressLog = new MigrationProgressLog({
    kind: MigrationKind.Schema,
    total: options.total === undefined ? 12 : options.total,
    describeWait: options.describeWait,
    now: (): number => {
      return nowMs;
    },
  });

  made.push(log);

  return log;
}

// Lets the heartbeat's promise chain run, with fake timers.
async function flush(): Promise<void> {
  for (let i: number = 0; i < 10; i++) {
    await Promise.resolve();
  }
}

async function advance(ms: number): Promise<void> {
  nowMs += ms;
  jest.advanceTimersByTime(ms);
  await flush();
}

beforeEach(() => {
  jest.useFakeTimers();
  nowMs = Date.parse("2026-12-04T10:00:00.000Z");
  printed = [];
  setLevel(ConfigLogLevel.ERROR);

  for (const method of ["info", "warn", "error", "log"] as const) {
    jest.spyOn(console, method).mockImplementation(capture);
  }
  jest.spyOn(console, "debug").mockImplementation((): void => {});
});

afterEach(() => {
  for (const log of made.splice(0)) {
    log.stop();
  }

  jest.clearAllTimers();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("at LOG_LEVEL=ERROR", () => {
  test("a migration says when it starts, and how long it took when it is done", () => {
    const progress: MigrationProgressLog = progressLog();

    progress.started({ name: "AddFooIndex1809230000000", index: 3 });
    nowMs += 4 * 60 * 1000 + 42 * 1000;
    progress.finished("AddFooIndex1809230000000");

    expect(printed).toEqual([
      "Applying schema migration AddFooIndex1809230000000 (3 of 12).",
      "Applied schema migration AddFooIndex1809230000000 (3 of 12) in 4m42s.",
    ]);
  });

  test("LOG_LEVEL=OFF says nothing", () => {
    setLevel(ConfigLogLevel.OFF);
    const progress: MigrationProgressLog = progressLog();

    progress.started({ name: "AddFooIndex1809230000000", index: 3 });
    progress.finished("AddFooIndex1809230000000");

    expect(printed).toEqual([]);
  });

  test("a place it does not know is left out", () => {
    const progress: MigrationProgressLog = progressLog({ total: null });

    progress.started({ name: "First", index: 1 });
    progress.finished("First");
    progress.started({ name: "Second", index: null });
    progress.finished("Second");

    expect(printed).toEqual([
      "Applying schema migration First (1).",
      "Applied schema migration First (1) in 0ms.",
      "Applying schema migration Second.",
      "Applied schema migration Second in 0ms.",
    ]);
  });
});

describe("a migration that runs long", () => {
  test("says it still runs every 30 seconds, and whether it waits for a lock", async () => {
    let clause: string = "running, not waiting for a lock";
    const progress: MigrationProgressLog = progressLog({
      describeWait: async (): Promise<string | null> => {
        return clause;
      },
    });

    progress.started({ name: "AddFooIndex1809230000000", index: 3 });

    await advance(MIGRATION_HEARTBEAT_INTERVAL_MS - 1);
    expect(printed).toHaveLength(1);

    await advance(1);
    clause =
      'waiting for a lock held by pid 4321 ("psql", idle in transaction)';
    await advance(MIGRATION_HEARTBEAT_INTERVAL_MS);

    nowMs += 12 * 1000;
    progress.finished("AddFooIndex1809230000000");
    await advance(5 * MIGRATION_HEARTBEAT_INTERVAL_MS);

    expect(printed).toEqual([
      "Applying schema migration AddFooIndex1809230000000 (3 of 12).",
      "Still applying schema migration AddFooIndex1809230000000 (3 of 12), 30s so far: running, not waiting for a lock.",
      'Still applying schema migration AddFooIndex1809230000000 (3 of 12), 1m00s so far: waiting for a lock held by pid 4321 ("psql", idle in transaction).',
      "Applied schema migration AddFooIndex1809230000000 (3 of 12) in 1m12s.",
    ]);
  });

  test("a migration done in under 30 seconds says no more than its two lines", async () => {
    const progress: MigrationProgressLog = progressLog();

    progress.started({ name: "Quick", index: 1 });
    await advance(29 * 1000);
    progress.finished("Quick");
    await advance(10 * MIGRATION_HEARTBEAT_INTERVAL_MS);

    expect(printed).toHaveLength(2);
  });

  test("a wait it cannot describe leaves the clause out; one that hangs does not hold the line up", async () => {
    const progress: MigrationProgressLog = progressLog({
      describeWait: (): Promise<string | null> => {
        return new Promise<string | null>((): void => {});
      },
    });

    progress.started({ name: "Slow", index: 1 });
    await advance(MIGRATION_HEARTBEAT_INTERVAL_MS);
    expect(printed).toHaveLength(1);

    await advance(5 * 1000);

    expect(printed[1]).toBe(
      "Still applying schema migration Slow (1 of 12), 35s so far.",
    );
  });

  test("a wait that fails to be described leaves the clause out", async () => {
    const progress: MigrationProgressLog = progressLog({
      describeWait: async (): Promise<string | null> => {
        throw new Error("permission denied for pg_stat_activity");
      },
    });

    progress.started({ name: "Slow", index: 1 });
    await advance(MIGRATION_HEARTBEAT_INTERVAL_MS);

    expect(printed[1]).toBe(
      "Still applying schema migration Slow (1 of 12), 30s so far.",
    );
  });

  test("between two attempts, it says what its runner waits for, and is timed from its first", async () => {
    const describeWait: Mock<() => Promise<string | null>> = jest.fn(
      async (): Promise<string | null> => {
        return "running, not waiting for a lock";
      },
    );
    const progress: MigrationProgressLog = progressLog({ describeWait });

    progress.started({ name: "Busy", index: 2 });
    nowMs += 2000;
    progress.interrupted("Busy");
    progress.retrying(
      "Busy",
      "waiting for a lock another session holds (rolled back 1 time for it so far)",
    );
    await advance(MIGRATION_HEARTBEAT_INTERVAL_MS);

    expect(describeWait).not.toHaveBeenCalled();
    expect(printed[1]).toBe(
      "Still applying schema migration Busy (2 of 12), 32s so far: waiting for a lock another session holds (rolled back 1 time for it so far).",
    );

    // Its next attempt says nothing new at ERROR; the heartbeat goes on.
    progress.started({ name: "Busy", index: 2 });
    await advance(MIGRATION_HEARTBEAT_INTERVAL_MS);
    expect(printed).toHaveLength(3);
    expect(printed[2]).toBe(
      "Still applying schema migration Busy (2 of 12), 1m02s so far: running, not waiting for a lock.",
    );

    progress.finished("Busy");
    expect(printed[3]).toBe(
      "Applied schema migration Busy (2 of 12) in 1m02s.",
    );
  });

  test("stop ends the heartbeat: a runner that gave up says no more", async () => {
    const progress: MigrationProgressLog = progressLog();

    progress.started({ name: "Broken", index: 1 });
    progress.stop();
    await advance(10 * MIGRATION_HEARTBEAT_INTERVAL_MS);

    expect(printed).toEqual(["Applying schema migration Broken (1 of 12)."]);
    expect(progress.getCurrentName()).toBeNull();
  });
});

describe("track", () => {
  test("runs the migration between its two lines, and gives back what it returned", async () => {
    const progress: MigrationProgressLog = new MigrationProgressLog({
      kind: MigrationKind.Startup,
      total: 3,
      now: (): number => {
        return nowMs;
      },
    });

    await expect(
      progress.track({ name: "SeedThing", index: 2 }, async () => {
        printed.push("(migrating)");
        nowMs += 850;
        return 7;
      }),
    ).resolves.toBe(7);

    expect(printed).toEqual([
      "Applying startup migration SeedThing (2 of 3).",
      "(migrating)",
      "Applied startup migration SeedThing (2 of 3) in 850ms.",
    ]);
  });

  test("a migration that throws is not said to be done, and its heartbeat stops", async () => {
    const progress: MigrationProgressLog = new MigrationProgressLog({
      kind: MigrationKind.Data,
      total: 5,
    });

    await expect(
      progress.track({ name: "AddThing", index: 4 }, async () => {
        throw new Error("boom");
      }),
    ).rejects.toThrow("boom");
    await advance(10 * MIGRATION_HEARTBEAT_INTERVAL_MS);

    expect(printed).toEqual(["Applying data migration AddThing (4 of 5)."]);
  });
});

// What /status/ready names while the App starts (BootStatus, #12924).
describe("getInProgress", () => {
  test("is the migration applied now: its place, since its first attempt, and how long it has run", () => {
    const progress: MigrationProgressLog = progressLog();
    const startedAt: number = nowMs;

    expect(MigrationProgressLog.getInProgress()).toBeNull();

    progress.started({ name: "AddFooIndex1809230000000", index: 3 });
    nowMs += 2000;
    progress.interrupted("AddFooIndex1809230000000");
    progress.retrying("AddFooIndex1809230000000", "waiting for a lock");
    progress.started({ name: "AddFooIndex1809230000000", index: 3 });
    nowMs += 4 * 60 * 1000 + 28 * 1000;

    expect(MigrationProgressLog.getInProgress()).toEqual({
      kind: MigrationKind.Schema,
      name: "AddFooIndex1809230000000",
      place: " (3 of 12)",
      since: new Date(startedAt),
      runningForMs: 4 * 60 * 1000 + 30 * 1000,
    });

    progress.finished("AddFooIndex1809230000000");

    expect(MigrationProgressLog.getInProgress()).toBeNull();
  });

  test("is none once its runner gave up", () => {
    const progress: MigrationProgressLog = progressLog();

    progress.started({ name: "Broken", index: 1 });
    expect(MigrationProgressLog.getInProgress()?.name).toBe("Broken");

    progress.stop();

    expect(MigrationProgressLog.getInProgress()).toBeNull();
  });

  test("of two runners, is the migration started last, until it is done", () => {
    const now: () => number = (): number => {
      return nowMs;
    };
    const data: MigrationProgressLog = new MigrationProgressLog({
      kind: MigrationKind.Data,
      total: 2,
      now,
    });
    const startup: MigrationProgressLog = new MigrationProgressLog({
      kind: MigrationKind.Startup,
      total: null,
      now,
    });

    data.started({ name: "AddThing", index: 1 });
    startup.started({ name: "SeedThing", index: null });

    expect(MigrationProgressLog.getInProgress()).toMatchObject({
      kind: MigrationKind.Startup,
      name: "SeedThing",
      place: "",
    });

    // The other runner's migration ending leaves it as it is.
    data.finished("AddThing");
    expect(MigrationProgressLog.getInProgress()?.name).toBe("SeedThing");

    startup.finished("SeedThing");
    expect(MigrationProgressLog.getInProgress()).toBeNull();
  });

  test("of two runners, once the migration started last is done, is the other's, which still runs", () => {
    const now: () => number = (): number => {
      return nowMs;
    };
    const data: MigrationProgressLog = new MigrationProgressLog({
      kind: MigrationKind.Data,
      total: 2,
      now,
    });
    const startup: MigrationProgressLog = new MigrationProgressLog({
      kind: MigrationKind.Startup,
      total: null,
      now,
    });
    const dataStartedAt: number = nowMs;

    data.started({ name: "AddThing", index: 1 });
    nowMs += 1000;
    startup.started({ name: "SeedThing", index: null });
    nowMs += 1000;
    startup.finished("SeedThing");

    expect(MigrationProgressLog.getInProgress()).toEqual({
      kind: MigrationKind.Data,
      name: "AddThing",
      place: " (1 of 2)",
      since: new Date(dataStartedAt),
      runningForMs: 2000,
    });

    // Another attempt of it is the attempt started last.
    startup.started({ name: "SeedOther", index: null });
    data.started({ name: "AddThing", index: 1 });
    expect(MigrationProgressLog.getInProgress()?.name).toBe("AddThing");

    data.stop();
    expect(MigrationProgressLog.getInProgress()?.name).toBe("SeedOther");

    startup.stop();
    expect(MigrationProgressLog.getInProgress()).toBeNull();
  });
});

describe("boundedLockWaitDescriber", () => {
  test("says the app pool's statements never wait long for a lock", async () => {
    await expect(boundedLockWaitDescriber(3000)!()).resolves.toBe(
      "not held up by a lock: none of its statements waits more than 3s for one",
    );
  });

  test("says nothing when that bound is off", () => {
    expect(boundedLockWaitDescriber(0)).toBeUndefined();
  });
});

describe("formatMigrationDuration", () => {
  test.each([
    [0, "0ms"],
    [850, "850ms"],
    [1000, "1s"],
    [59 * 1000, "59s"],
    [60 * 1000, "1m00s"],
    [4 * 60 * 1000 + 30 * 1000, "4m30s"],
    [62 * 60 * 1000, "1h02m"],
  ])("%d ms is %s", (durationInMs: number, expected: string) => {
    expect(formatMigrationDuration(durationInMs)).toBe(expected);
  });
});
