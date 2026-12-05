import SchemaMigrationProgress, {
  describeMigrationSession,
  MIGRATION_SESSION_QUERY,
} from "../../../../Server/Infrastructure/Postgres/SchemaMigrationProgress";
import SchemaMigrationRunner, {
  SchemaMigrationLockPolicy,
} from "../../../../Server/Infrastructure/Postgres/SchemaMigrationRunner";
import ConfigLogLevel from "../../../../Server/Types/ConfigLogLevel";
import {
  MigrationRunRecorder,
  MigrationRunStep,
} from "../../../../Server/Utils/Database/MigrationRunRecorder";
import logger from "../../../../Server/Utils/Logger";
import { MigrationRunPhase } from "../../../../Types/Database/MigrationRun";
import Sleep from "../../../../Types/Sleep";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { messageOfPrintedLine } from "../../../Helpers/PrintedLogLine";
import type { Mock } from "jest-mock";
import { DataSource, MigrationInterface, QueryRunner } from "typeorm";

/*
 * Which schema migration an upgrade is on, said at LOG_LEVEL=ERROR (#12884):
 * TypeORM applies them in one call, so each migration's up() is followed -
 * its start, its commit (TypeORM goes on to the next only then), and,
 * every 30 seconds while it runs longer, whether it waits for a lock and
 * whose, read through another connection by its session's backend pid.
 *
 * TypeORM's runner is a stand-in here that calls up() the way it does, in
 * order, for what is still pending; the clock and the timers are Jest's.
 * Against Postgres it is SchemaMigrationLockRetryPostgres.test.ts.
 */

const POLICY: SchemaMigrationLockPolicy = {
  lockTimeoutInMs: 2000,
  retryTimeoutInMs: 60_000,
  firstRetryDelayInMs: 40_000,
  maxRetryDelayInMs: 40_000,
};

const MIGRATION_PID: number = 777;

let printed: Array<string> = [];

// What the console prints, after the time and level each line starts with.
function capture(line: unknown): void {
  printed.push(messageOfPrintedLine(line));
}

// Lets promise chains run, with fake timers.
async function flush(): Promise<void> {
  for (let i: number = 0; i < 20; i++) {
    await Promise.resolve();
  }
}

// The clock and the timers move on together.
async function advance(ms: number): Promise<void> {
  jest.advanceTimersByTime(ms);
  await flush();
}

function lockTimeout(): Error {
  return Object.assign(new Error("canceling statement due to lock timeout"), {
    code: "55P03",
    query: 'ALTER TABLE "Monitor" ADD "isArchived" boolean',
  });
}

type Up = (queryRunner: QueryRunner) => Promise<void>;

class TestMigration implements MigrationInterface {
  public name: string;
  private readonly body: Up;

  public constructor(name: string, body?: Up) {
    this.name = name;
    this.body =
      body ||
      (async (): Promise<void> => {
        await advance(1500);
      });
  }

  public async up(queryRunner: QueryRunner): Promise<void> {
    await this.body(queryRunner);
  }

  public async down(): Promise<void> {
    return undefined;
  }
}

interface FakeTypeOrm {
  dataSource: DataSource;
  pending: Array<string>;
  observerQuery: Mock<
    (sql: string, parameters?: Array<unknown>) => Promise<unknown>
  >;
  observer: DataSource;
}

/*
 * A DataSource whose runMigrations calls up() as TypeORM does: each still
 * pending, in order, on one query runner; a migration is recorded (no
 * longer pending) once its up() returns, and a failure stops the run.
 */
function fakeTypeOrm(migrations: Array<TestMigration>): FakeTypeOrm {
  const state: FakeTypeOrm = {
    pending: migrations.map((migration: TestMigration): string => {
      return migration.name;
    }),
  } as FakeTypeOrm;
  const queryRunner: QueryRunner = {
    databaseConnection: { processID: MIGRATION_PID },
  } as unknown as QueryRunner;

  state.dataSource = {
    migrations: migrations,
    query: jest.fn(async (): Promise<Array<unknown>> => {
      return [];
    }),
    runMigrations: async (): Promise<Array<{ name: string }>> => {
      const ran: Array<{ name: string }> = [];

      for (const migration of migrations) {
        if (!state.pending.includes(migration.name)) {
          continue;
        }

        await migration.up(queryRunner);
        state.pending = state.pending.filter((name: string): boolean => {
          return name !== migration.name;
        });
        ran.push({ name: migration.name });
      }

      return ran;
    },
  } as unknown as DataSource;

  state.observerQuery = jest.fn<
    (sql: string, parameters?: Array<unknown>) => Promise<unknown>
  >(async (): Promise<unknown> => {
    return [{ state: "active", waitEventType: null, blockers: null }];
  });
  state.observer = {
    isInitialized: true,
    query: state.observerQuery,
  } as unknown as DataSource;

  jest
    .spyOn(SchemaMigrationRunner, "getPendingMigrationNames")
    .mockImplementation(async (): Promise<Array<string>> => {
      return [...state.pending];
    });

  return state;
}

beforeEach(() => {
  jest.useFakeTimers({ now: Date.parse("2026-12-04T10:00:00.000Z") });
  printed = [];
  jest.spyOn(logger, "getLogLevel").mockReturnValue(ConfigLogLevel.ERROR);

  for (const method of ["info", "warn", "error", "log"] as const) {
    jest.spyOn(console, method).mockImplementation(capture);
  }
  jest.spyOn(console, "debug").mockImplementation((): void => {});
  jest.spyOn(Math, "random").mockReturnValue(0.5);
  jest.spyOn(Sleep, "sleep").mockImplementation(async (ms: number) => {
    await advance(ms);
  });
});

afterEach(() => {
  jest.clearAllTimers();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("an upgrade's schema migrations, at LOG_LEVEL=ERROR", () => {
  test("each says when it starts and, once committed, how long it took", async () => {
    const typeOrm: FakeTypeOrm = fakeTypeOrm([
      new TestMigration("AddFirst1809230000000"),
      new TestMigration("AddSecond1809230010000"),
      new TestMigration("AddThird1809230020000"),
    ]);

    await expect(
      SchemaMigrationRunner.applyPendingMigrations(typeOrm.dataSource, POLICY, {
        observer: typeOrm.observer,
      }),
    ).resolves.toEqual([
      "AddFirst1809230000000",
      "AddSecond1809230010000",
      "AddThird1809230020000",
    ]);

    expect(printed).toEqual([
      "Applying 3 pending schema migration(s), AddFirst1809230000000 first. A statement waits at most 2000 ms for a lock; a migration that runs out is rolled back and retried.",
      "Applying schema migration AddFirst1809230000000 (1 of 3).",
      "Applied schema migration AddFirst1809230000000 (1 of 3) in 2s.",
      "Applying schema migration AddSecond1809230010000 (2 of 3).",
      "Applied schema migration AddSecond1809230010000 (2 of 3) in 2s.",
      "Applying schema migration AddThird1809230020000 (3 of 3).",
      "Applied schema migration AddThird1809230020000 (3 of 3) in 2s.",
      "Applied 3 schema migration(s) in 5 s.",
    ]);
  });

  test("one that runs long says every 30 seconds whose lock it waits for, read by its session's pid", async () => {
    const typeOrm: FakeTypeOrm = fakeTypeOrm([
      new TestMigration("AddIndex1809230000000", async (): Promise<void> => {
        await advance(30_000);
        await advance(30_000);
        await advance(5_000);
      }),
    ]);

    typeOrm.observerQuery.mockResolvedValueOnce([
      { state: "active", waitEventType: "CPU", blockers: null },
    ]);
    typeOrm.observerQuery.mockResolvedValueOnce([
      {
        state: "active",
        waitEventType: "Lock",
        blockers: [
          {
            pid: 4321,
            applicationName: "psql",
            state: "idle in transaction",
            transactionAgeInSeconds: 720,
          },
        ],
      },
    ]);

    await SchemaMigrationRunner.applyPendingMigrations(
      typeOrm.dataSource,
      POLICY,
      { observer: typeOrm.observer },
    );

    expect(typeOrm.observerQuery).toHaveBeenCalledWith(
      MIGRATION_SESSION_QUERY,
      [MIGRATION_PID],
    );
    expect(printed.slice(1)).toEqual([
      "Applying schema migration AddIndex1809230000000 (1 of 1).",
      "Still applying schema migration AddIndex1809230000000 (1 of 1), 30s so far: running, not waiting for a lock.",
      'Still applying schema migration AddIndex1809230000000 (1 of 1), 1m00s so far: waiting for a lock held by pid 4321 ("psql", idle in transaction, in a transaction open 12m00s).',
      "Applied schema migration AddIndex1809230000000 (1 of 1) in 1m05s.",
      "Applied 1 schema migration(s) in 65 s.",
    ]);
  });

  test("one rolled back for a lock starts once, waits saying so, and is timed from its first attempt", async () => {
    let attempts: number = 0;
    const typeOrm: FakeTypeOrm = fakeTypeOrm([
      new TestMigration("AddFirst1809230000000"),
      new TestMigration(
        "AlterMonitor1809230010000",
        async (): Promise<void> => {
          attempts++;
          await advance(2000);

          if (attempts === 1) {
            throw lockTimeout();
          }
        },
      ),
    ]);

    await SchemaMigrationRunner.applyPendingMigrations(
      typeOrm.dataSource,
      POLICY,
      { observer: typeOrm.observer },
    );

    expect(attempts).toBe(2);
    expect(printed).toEqual([
      expect.stringContaining("Applying 2 pending schema migration(s)"),
      "Applying schema migration AddFirst1809230000000 (1 of 2).",
      "Applied schema migration AddFirst1809230000000 (1 of 2) in 2s.",
      "Applying schema migration AlterMonitor1809230010000 (2 of 2).",
      expect.stringContaining(
        "Schema migration AlterMonitor1809230010000 rolled back: canceling statement due to lock timeout",
      ),
      "No transaction in this database has been open for longer than a migration lock wait; the locks were held by a stream of shorter ones.",
      "Still applying schema migration AlterMonitor1809230010000 (2 of 2), 30s so far: waiting for a lock another session holds (rolled back 1 time for it so far, and tried again for 1m00s at most).",
      "Applied schema migration AlterMonitor1809230010000 (2 of 2) in 44s.",
      "Applied 2 schema migration(s) in 46 s.",
    ]);
  });

  test("a run that fails says no migration is done, puts up() back and says no more", async () => {
    const broken: TestMigration = new TestMigration(
      "Broken1809230000000",
      async (): Promise<void> => {
        throw new Error('column "x" does not exist');
      },
    );
    const typeOrm: FakeTypeOrm = fakeTypeOrm([broken]);

    await expect(
      SchemaMigrationRunner.applyPendingMigrations(typeOrm.dataSource, POLICY, {
        observer: typeOrm.observer,
      }),
    ).rejects.toThrow('column "x" does not exist');
    await advance(10 * 30_000);

    expect(printed.slice(1)).toEqual([
      "Applying schema migration Broken1809230000000 (1 of 1).",
    ]);
    expect(Object.prototype.hasOwnProperty.call(broken, "up")).toBe(false);
  });

  test("up() is TypeORM's own again once the run is over", async () => {
    const migration: TestMigration = new TestMigration("AddFirst1809230000000");
    const typeOrm: FakeTypeOrm = fakeTypeOrm([migration]);

    await SchemaMigrationRunner.applyPendingMigrations(
      typeOrm.dataSource,
      POLICY,
    );

    expect(migration.up).toBe(TestMigration.prototype.up);
  });

  test("without another connection, a heartbeat says how long it has run, and no more", async () => {
    const typeOrm: FakeTypeOrm = fakeTypeOrm([
      new TestMigration("AddIndex1809230000000", async (): Promise<void> => {
        await advance(30_000);
        await advance(1_000);
      }),
    ]);

    await SchemaMigrationRunner.applyPendingMigrations(
      typeOrm.dataSource,
      POLICY,
    );

    expect(printed[2]).toBe(
      "Still applying schema migration AddIndex1809230000000 (1 of 1), 30s so far.",
    );
  });
});

interface FakeRecorder {
  recorder: MigrationRunRecorder;
  beginStep: Mock<
    (data: {
      phase: MigrationRunPhase;
      dataSource?: DataSource | null | undefined;
    }) => MigrationRunStep
  >;
  migrationStarted: Mock<
    (data: { name: string; index: number | null; total: number | null }) => void
  >;
  endStep: Mock<(step: MigrationRunStep) => Promise<void>>;
  fail: Mock<(error: unknown) => Promise<void>>;
}

// The run's row, as SchemaMigrationRunner tells it (MigrationRunRecorder).
function fakeRecorder(): FakeRecorder {
  const step: MigrationRunStep = { ownsRun: true };
  const fake: FakeRecorder = {
    beginStep: jest.fn((): MigrationRunStep => {
      return step;
    }),
    migrationStarted: jest.fn((): void => {}),
    endStep: jest.fn(async (): Promise<void> => {}),
    fail: jest.fn(async (): Promise<void> => {}),
  } as unknown as FakeRecorder;

  fake.recorder = fake as unknown as MigrationRunRecorder;

  return fake;
}

/*
 * The run's row every build reads (#12883): the old release's pods say from
 * it, during an upgrade, which migration the new release's Job is on.
 */
describe("the schema step in the run's row", () => {
  test("each migration that starts is told by its place among the pending ones, and the step ends", async () => {
    const typeOrm: FakeTypeOrm = fakeTypeOrm([
      new TestMigration("AddFirst1809230000000"),
      new TestMigration("AddSecond1809230010000"),
    ]);
    const run: FakeRecorder = fakeRecorder();

    await SchemaMigrationRunner.applyPendingMigrations(
      typeOrm.dataSource,
      POLICY,
      { observer: typeOrm.observer, recorder: run.recorder },
    );

    expect(run.beginStep).toHaveBeenCalledWith({
      phase: MigrationRunPhase.PostgresSchema,
      dataSource: typeOrm.observer,
    });
    expect(run.migrationStarted.mock.calls).toEqual([
      [{ name: "AddFirst1809230000000", index: 1, total: 2 }],
      [{ name: "AddSecond1809230010000", index: 2, total: 2 }],
    ]);
    expect(run.endStep).toHaveBeenCalledWith({ ownsRun: true });
    expect(run.fail).not.toHaveBeenCalled();
  });

  test("a run that fails is told before the error goes on, and its step does not end", async () => {
    const broken: Error = new Error('column "x" does not exist');
    const typeOrm: FakeTypeOrm = fakeTypeOrm([
      new TestMigration("Broken1809230000000", async (): Promise<void> => {
        throw broken;
      }),
    ]);
    const run: FakeRecorder = fakeRecorder();

    await expect(
      SchemaMigrationRunner.applyPendingMigrations(typeOrm.dataSource, POLICY, {
        observer: typeOrm.observer,
        recorder: run.recorder,
      }),
    ).rejects.toThrow('column "x" does not exist');

    expect(run.fail).toHaveBeenCalledWith(broken);
    expect(run.endStep).not.toHaveBeenCalled();
  });

  test("a row that cannot be told is not heard: the migrations go on", async () => {
    const typeOrm: FakeTypeOrm = fakeTypeOrm([
      new TestMigration("AddFirst1809230000000"),
    ]);
    const run: FakeRecorder = fakeRecorder();

    run.migrationStarted.mockImplementation((): void => {
      throw new Error("not now");
    });

    await expect(
      SchemaMigrationRunner.applyPendingMigrations(typeOrm.dataSource, POLICY, {
        observer: typeOrm.observer,
        recorder: run.recorder,
      }),
    ).resolves.toEqual(["AddFirst1809230000000"]);
  });

  test("a boot with nothing pending begins no step, so it leaves no run", async () => {
    const typeOrm: FakeTypeOrm = fakeTypeOrm([]);
    const run: FakeRecorder = fakeRecorder();

    await SchemaMigrationRunner.applyPendingMigrations(
      typeOrm.dataSource,
      POLICY,
      { observer: typeOrm.observer, recorder: run.recorder },
    );

    expect(run.beginStep).not.toHaveBeenCalled();
  });
});

describe("SchemaMigrationProgress on its own", () => {
  test("a place is counted as migrations start when the pending list could not be read", async () => {
    const progress: SchemaMigrationProgress = new SchemaMigrationProgress({
      pendingAtStart: null,
    });
    const first: TestMigration = new TestMigration("First");
    const second: TestMigration = new TestMigration("Second");
    progress.watch({ migrations: [first, second] } as unknown as DataSource);

    await first.up({} as QueryRunner);
    await second.up({} as QueryRunner);
    progress.runSucceeded();
    progress.stop();

    expect(printed).toEqual([
      "Applying schema migration First (1).",
      "Applied schema migration First (1) in 2s.",
      "Applying schema migration Second (2).",
      "Applied schema migration Second (2) in 2s.",
    ]);
  });
});

describe("describeMigrationSession", () => {
  test.each([
    [null, null],
    [
      { state: "active", waitEventType: "IO", blockers: null },
      "running, not waiting for a lock",
    ],
    [
      { state: "active", waitEventType: "Lock", blockers: [] },
      "waiting for a lock",
    ],
    [
      {
        state: "active",
        waitEventType: "Lock",
        blockers: [
          {
            pid: 12,
            applicationName: "pg_dump",
            state: "active",
            transactionAgeInSeconds: 3725,
          },
          {
            pid: 13,
            applicationName: null,
            state: null,
            transactionAgeInSeconds: null,
          },
          {
            pid: 14,
            applicationName: null,
            state: null,
            transactionAgeInSeconds: null,
          },
        ],
      },
      'waiting for a lock held by pid 12 ("pg_dump", active, in a transaction open 1h02m) and 2 other sessions',
    ],
    [
      {
        state: "active",
        waitEventType: "Lock",
        blockers: [
          {
            pid: 15,
            applicationName: 'evil"\nname',
            state: null,
            transactionAgeInSeconds: null,
          },
        ],
      },
      'waiting for a lock held by pid 15 ("evilname")',
    ],
    [
      {
        state: "active",
        waitEventType: "Lock",
        blockers: [
          {
            pid: 16,
            applicationName: "",
            state: null,
            transactionAgeInSeconds: null,
          },
        ],
      },
      "waiting for a lock held by pid 16",
    ],
  ])("%j says %j", (session: unknown, expected: string | null) => {
    expect(
      describeMigrationSession(
        session as Parameters<typeof describeMigrationSession>[0],
      ),
    ).toBe(expected);
  });
});
