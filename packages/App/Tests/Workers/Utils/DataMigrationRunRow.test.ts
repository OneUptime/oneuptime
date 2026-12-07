import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  APP_CONNECTION_OPTIONS,
  answerAsFreeLock,
  standInForLockConnection,
} from "../../Helpers/MigrationLockConnection";

/*
 * THE DATA MIGRATIONS IN THE RUN'S ROW (#12883).
 *
 * The migrate Job keeps one row of MigrationRun up to date through every
 * step, and a process that migrates as it starts writes one for each step
 * with migrations to apply (MigrationRunRecorder): the old release's pods
 * read it during an upgrade, to say which migration the new release is on,
 * and why it stopped. The data migrations are the step that runs longest.
 * The runner's lists and reads are replaced as in
 * MigrationRunnerConcurrency.test.ts, and the recorder by a stand-in.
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

jest.mock("../../../FeatureSet/Workers/DataMigrations/Index", () => {
  return { __esModule: true, default: dataMigrations };
});

// Each query on the lock's connection (standInForLockConnection).
const lockQuery: any = jest.fn();

// The lock's connection is opened with its options.
const dataSource: unknown = { options: APP_CONNECTION_OPTIONS };

jest.mock("Common/Server/Infrastructure/PostgresDatabase", () => {
  return {
    __esModule: true,
    default: {
      getDataSource: (): unknown => {
        return dataSource;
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
    MigrationFailureType: { DataMigration: "DataMigration" },
    recordMigrationFailure: async (): Promise<void> => {},
  };
});

const beginStep: any = jest.fn();
const migrationStarted: any = jest.fn();
const endStep: any = jest.fn();
const fail: any = jest.fn();

jest.mock("Common/Server/Utils/Database/MigrationRunRecorder", () => {
  return {
    __esModule: true,
    default: {
      beginStep: (...args: Array<unknown>): unknown => {
        return beginStep(...args);
      },
      migrationStarted: (...args: Array<unknown>): unknown => {
        return migrationStarted(...args);
      },
      endStep: (...args: Array<unknown>): unknown => {
        return endStep(...args);
      },
      fail: (...args: Array<unknown>): unknown => {
        return fail(...args);
      },
    },
  };
});

/* eslint-disable @typescript-eslint/no-var-requires */
/* eslint-disable @typescript-eslint/no-require-imports */
const RunDatabaseMigrations: () => Promise<void> =
  require("../../../FeatureSet/Workers/Utils/DataMigration").default;
const logger: {
  error: (...args: Array<unknown>) => void;
  warn: (...args: Array<unknown>) => void;
  debug: (...args: Array<unknown>) => void;
  info: (...args: Array<unknown>) => void;
} = require("Common/Server/Utils/Logger").default;
/* eslint-enable @typescript-eslint/no-require-imports */
/* eslint-enable @typescript-eslint/no-var-requires */

const STEP: { ownsRun: boolean } = { ownsRun: true };

function buildMigration(
  name: string,
  migrate?: () => Promise<void>,
): FakeMigration {
  return {
    name: name,
    migrate: jest.fn(migrate || (async (): Promise<void> => {})),
    rollback: jest.fn(async (): Promise<void> => {}),
    runsInClusterMode: jest.fn((): boolean => {
      return true;
    }),
  };
}

beforeEach(() => {
  dataMigrations.length = 0;

  for (const mock of [
    findBy,
    findOneBy,
    create,
    lockQuery,
    beginStep,
    migrationStarted,
    endStep,
    fail,
  ]) {
    mock.mockReset();
  }

  findBy.mockResolvedValue([]);
  findOneBy.mockResolvedValue(null);
  create.mockResolvedValue({});
  lockQuery.mockImplementation(answerAsFreeLock);
  standInForLockConnection(
    (sql: string, params?: Array<unknown>): Promise<unknown> => {
      return lockQuery(sql, params);
    },
  );
  beginStep.mockReturnValue(STEP);
  endStep.mockResolvedValue(undefined);
  fail.mockResolvedValue(undefined);

  for (const method of ["error", "warn", "debug", "info"] as const) {
    jest.spyOn(logger, method).mockImplementation((): void => {});
  }
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the data migrations in the run's row", () => {
  test("the pending ones are one step: each that starts is told with its place, and the step ends", async () => {
    dataMigrations.push(
      buildMigration("AddFirstThing"),
      buildMigration("AddSecondThing"),
    );

    await RunDatabaseMigrations();

    expect(beginStep).toHaveBeenCalledWith({
      phase: "DataMigration",
      dataSource: dataSource,
    });
    expect(migrationStarted.mock.calls).toEqual([
      [{ name: "AddFirstThing", index: 1, total: 2 }],
      [{ name: "AddSecondThing", index: 2, total: 2 }],
    ]);
    expect(endStep).toHaveBeenCalledWith(STEP);
    expect(fail).not.toHaveBeenCalled();
  });

  test("one that fails is told with its error, and the step does not end", async () => {
    const boom: Error = new Error('column "thing" does not exist');

    dataMigrations.push(
      buildMigration("BrokenThing", async (): Promise<void> => {
        throw boom;
      }),
      buildMigration("NextThing"),
    );

    await expect(RunDatabaseMigrations()).rejects.toThrow(
      'Data migration "BrokenThing" failed',
    );

    expect(migrationStarted.mock.calls).toEqual([
      [{ name: "BrokenThing", index: 1, total: 2 }],
    ]);
    expect(fail).toHaveBeenCalledWith(boom);
    expect(endStep).not.toHaveBeenCalled();
  });

  test("a lock that cannot be taken is told as the run's failure", async () => {
    const refused: Error = new Error("Connection terminated unexpectedly");

    dataMigrations.push(buildMigration("AddFirstThing"));
    lockQuery.mockRejectedValue(refused);

    await expect(RunDatabaseMigrations()).rejects.toThrow(
      "Connection terminated unexpectedly",
    );

    expect(fail).toHaveBeenCalledWith(refused);
    expect(endStep).not.toHaveBeenCalled();
  });

  test("a boot with nothing pending begins no step, so it leaves no run", async () => {
    dataMigrations.push(buildMigration("DoneLongAgo"));
    findBy.mockResolvedValue([{ name: "DoneLongAgo" }]);

    await RunDatabaseMigrations();

    expect(beginStep).not.toHaveBeenCalled();
  });
});
