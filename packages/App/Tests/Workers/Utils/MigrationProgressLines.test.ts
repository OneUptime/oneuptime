import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { messageOfPrintedLine } from "Common/Tests/Helpers/PrintedLogLine";

/*
 * WHAT THE DATA AND STARTUP MIGRATIONS SAY, AT LOG_LEVEL=ERROR (#12884).
 *
 * An upgrade runs the pending data migrations, and every boot the startup
 * migrations, before the app answers. Their lines were debug, so Docker
 * Compose's LOG_LEVEL=ERROR showed nothing while a long one ran. Each now
 * says when it starts, every 30 seconds while it runs longer, and how long
 * it took once done - printed through the real logger, at ERROR, as `docker
 * compose logs app` shows it. The runners' lists and reads are replaced as
 * in MigrationRunnerConcurrency.test.ts.
 */

/*
 * `any` rather than jest.Mock: the runner is driven through @jest/globals,
 * whose Mock<> generics do not line up with the ambient @types/jest ones.
 */
interface FakeMigration {
  name: string;
  migrate: any;
  rollback: any;
  runsInClusterMode: any;
}

const dataMigrations: Array<FakeMigration> = [];
const startupMigrations: Array<FakeMigration> = [];

jest.mock("../../../FeatureSet/Workers/DataMigrations/Index", () => {
  return { __esModule: true, default: dataMigrations };
});

jest.mock("../../../FeatureSet/Workers/StartupMigrations/Index", () => {
  return { __esModule: true, default: startupMigrations };
});

jest.mock("Common/Server/Infrastructure/PostgresDatabase", () => {
  return {
    __esModule: true,
    default: {
      getDataSource: (): unknown => {
        return {
          createQueryRunner: () => {
            return {
              connect: async (): Promise<void> => {},
              query: async (): Promise<Array<unknown>> => {
                return [{ pg_advisory_unlock: true }];
              },
              release: async (): Promise<void> => {},
            };
          },
        };
      },
    },
  };
});

const findBy: any = jest.fn();
const findOneBy: any = jest.fn();
const create: any = jest.fn();

jest.mock("Common/Server/Services/DataMigrationService", () => {
  return {
    __esModule: true,
    default: {
      findBy: (...args: Array<unknown>): unknown => {
        return findBy(...args);
      },
      findOneBy: (...args: Array<unknown>): unknown => {
        return findOneBy(...args);
      },
      create: (...args: Array<unknown>): unknown => {
        return create(...args);
      },
    },
  };
});

jest.mock("Common/Server/Utils/Database/MigrationFailureLog", () => {
  return {
    __esModule: true,
    MigrationFailureType: {
      DataMigration: "DataMigration",
      StartupMigration: "StartupMigration",
    },
    recordMigrationFailure: async (): Promise<void> => {},
    /*
     * A startup migration that ran clears its earlier failures (#12891);
     * the real one never throws.
     */
    clearMigrationFailures: async (): Promise<void> => {},
  };
});

/* eslint-disable @typescript-eslint/no-var-requires */
/* eslint-disable @typescript-eslint/no-require-imports */
const RunDatabaseMigrations: () => Promise<void> =
  require("../../../FeatureSet/Workers/Utils/DataMigration").default;
const RunStartupMigrations: () => Promise<void> =
  require("../../../FeatureSet/Workers/Utils/StartupMigration").default;
const logger: { getLogLevel: () => unknown } =
  require("Common/Server/Utils/Logger").default;
const ConfigLogLevel: { ERROR: unknown } =
  require("Common/Server/Types/ConfigLogLevel").default;
/* eslint-enable @typescript-eslint/no-require-imports */
/* eslint-enable @typescript-eslint/no-var-requires */

const HEARTBEAT_MS: number = 30 * 1000;

let printed: Array<string> = [];

/*
 * What the console prints, after the time and level each line starts with:
 * of an Error, the first line of its stack, its name and message.
 */
function capture(line: unknown): void {
  printed.push(messageOfPrintedLine(line).split("\n")[0]!);
}

// Lets promise chains run, with fake timers.
async function flush(): Promise<void> {
  for (let i: number = 0; i < 20; i++) {
    await Promise.resolve();
  }
}

async function advance(ms: number): Promise<void> {
  jest.advanceTimersByTime(ms);
  await flush();
}

function buildMigration(
  name: string,
  migrate?: () => Promise<void>,
): FakeMigration {
  return {
    name: name,
    migrate: jest.fn(
      migrate ||
        (async (): Promise<void> => {
          await advance(1500);
        }),
    ),
    rollback: jest.fn(async (): Promise<void> => {}),
    runsInClusterMode: jest.fn((): boolean => {
      return true;
    }),
  };
}

beforeEach(() => {
  jest.useFakeTimers({
    now: Date.parse("2026-12-04T10:00:00.000Z"),
    doNotFake: ["performance", "hrtime"],
  });
  printed = [];
  dataMigrations.length = 0;
  startupMigrations.length = 0;
  findBy.mockReset();
  findOneBy.mockReset();
  create.mockReset();
  findBy.mockResolvedValue([]);
  findOneBy.mockResolvedValue(null);
  create.mockResolvedValue({});

  jest.spyOn(logger, "getLogLevel").mockReturnValue(ConfigLogLevel.ERROR);

  for (const method of ["info", "warn", "error", "log"] as const) {
    jest.spyOn(console, method).mockImplementation(capture);
  }
  jest.spyOn(console, "debug").mockImplementation((): void => {});
});

afterEach(() => {
  jest.clearAllTimers();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("data migrations, at LOG_LEVEL=ERROR", () => {
  test("each says when it starts, and how long it took once it is recorded", async () => {
    dataMigrations.push(
      buildMigration("AddFirstThing"),
      buildMigration("AddSecondThing", async (): Promise<void> => {}),
    );

    await RunDatabaseMigrations();

    expect(printed).toEqual([
      "Applying data migration AddFirstThing (1 of 2).",
      "Applied data migration AddFirstThing (1 of 2) in 2s.",
      "Applying data migration AddSecondThing (2 of 2).",
      "Applied data migration AddSecondThing (2 of 2) in 0ms.",
    ]);
  });

  test("one that runs long says every 30 seconds that it runs, not held up by a lock", async () => {
    dataMigrations.push(
      buildMigration("BackfillThing", async (): Promise<void> => {
        await advance(HEARTBEAT_MS);
        await advance(HEARTBEAT_MS);
        await advance(10 * 1000);
      }),
    );

    await RunDatabaseMigrations();

    expect(printed).toHaveLength(4);
    expect(printed[0]).toBe("Applying data migration BackfillThing (1 of 1).");
    expect(printed[1]).toMatch(
      /^Still applying data migration BackfillThing \(1 of 1\), 30s so far: not held up by a lock: none of its statements waits more than \S+ for one\.$/,
    );
    expect(printed[2]).toMatch(
      /^Still applying data migration BackfillThing \(1 of 1\), 1m00s so far: /,
    );
    expect(printed[3]).toBe(
      "Applied data migration BackfillThing (1 of 1) in 1m10s.",
    );
  });

  test("one that fails is not said to be done, its heartbeat stops, and the ones after it do not start", async () => {
    dataMigrations.push(
      buildMigration("BrokenThing", async (): Promise<void> => {
        await advance(1000);
        throw new Error("boom");
      }),
      buildMigration("NextThing"),
    );

    await expect(RunDatabaseMigrations()).rejects.toThrow(
      'Data migration "BrokenThing" failed',
    );
    await advance(10 * HEARTBEAT_MS);

    expect(printed[0]).toBe("Applying data migration BrokenThing (1 of 2).");
    expect(printed).toContain("Database Migration Failed:BrokenThing");
    expect(
      printed.filter((line: string): boolean => {
        return line.includes("data migration");
      }),
    ).toEqual(["Applying data migration BrokenThing (1 of 2)."]);
  });

  test("one another process ran meanwhile says nothing; the others keep their place", async () => {
    dataMigrations.push(
      buildMigration("RanElsewhere"),
      buildMigration("RunHere"),
    );
    findOneBy.mockImplementation(
      async (args: { query: { name: string } }): Promise<unknown> => {
        return args.query.name === "RanElsewhere"
          ? { name: "RanElsewhere" }
          : null;
      },
    );

    await RunDatabaseMigrations();

    expect(printed).toEqual([
      "Applying data migration RunHere (2 of 2).",
      "Applied data migration RunHere (2 of 2) in 2s.",
    ]);
  });

  test("none pending says nothing: a boot in steady state logs no more than before", async () => {
    dataMigrations.push(buildMigration("DoneLongAgo"));
    findBy.mockResolvedValue([{ name: "DoneLongAgo" }]);

    await RunDatabaseMigrations();

    expect(printed).toEqual([]);
  });
});

describe("startup migrations, at LOG_LEVEL=ERROR", () => {
  test("each says when it starts and how long it took", async () => {
    startupMigrations.push(
      buildMigration("SeedFirst"),
      buildMigration("SeedSecond", async (): Promise<void> => {}),
    );

    await RunStartupMigrations();

    expect(printed).toEqual([
      "Applying startup migration SeedFirst (1 of 2).",
      "Applied startup migration SeedFirst (1 of 2) in 2s.",
      "Applying startup migration SeedSecond (2 of 2).",
      "Applied startup migration SeedSecond (2 of 2) in 0ms.",
    ]);
  });

  test("one that fails is said as before, and the next still runs", async () => {
    startupMigrations.push(
      buildMigration("SeedBroken", async (): Promise<void> => {
        throw new Error("boom");
      }),
      buildMigration("SeedNext"),
    );

    await RunStartupMigrations();
    await advance(10 * HEARTBEAT_MS);

    expect(printed).toEqual([
      "Applying startup migration SeedBroken (1 of 2).",
      "Startup Migration Failed: SeedBroken",
      "Error: boom",
      "Applying startup migration SeedNext (2 of 2).",
      "Applied startup migration SeedNext (2 of 2) in 2s.",
    ]);
  });
});
