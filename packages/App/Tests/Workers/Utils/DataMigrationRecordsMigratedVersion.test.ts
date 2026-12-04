import { beforeEach, describe, expect, jest, test } from "@jest/globals";

/*
 * The data migrations record the version whose migrations completed
 * (#12864): the migrate Job checks the next upgrade from it and refuses one
 * that skips a major version. Recorded when they are done - nothing was
 * pending, or all that was ran - and never when one failed: that version's
 * migrations are not complete. Common's MigratedVersion.test.ts holds what
 * the record itself does.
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

const runner: any = {
  connect: jest.fn(async (): Promise<void> => {}),
  query: jest.fn(async (sql: string): Promise<unknown> => {
    return sql.includes("pg_advisory_unlock")
      ? [{ pg_advisory_unlock: true }]
      : [{}];
  }),
  release: jest.fn(async (): Promise<void> => {}),
};

const dataSource: unknown = {
  createQueryRunner: (): unknown => {
    return runner;
  },
};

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
    recordMigrationFailure: jest.fn(async (): Promise<void> => {}),
  };
});

const record: any = jest.fn(async (): Promise<void> => {});

jest.mock("Common/Server/Utils/Database/MigratedVersion", () => {
  return {
    __esModule: true,
    default: {
      record: (...args: Array<unknown>): unknown => {
        return record(...args);
      },
    },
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

/* eslint-disable @typescript-eslint/no-var-requires */
/* eslint-disable @typescript-eslint/no-require-imports */
const RunDatabaseMigrations: () => Promise<void> =
  require("../../../FeatureSet/Workers/Utils/DataMigration").default;
/* eslint-enable @typescript-eslint/no-require-imports */
/* eslint-enable @typescript-eslint/no-var-requires */

function buildMigration(name: string, fails: boolean = false): FakeMigration {
  return {
    name: name,
    migrate: jest.fn(async (): Promise<void> => {
      if (fails) {
        throw new Error(`${name} exploded`);
      }
    }),
    rollback: jest.fn(async (): Promise<void> => {}),
    runsInClusterMode: jest.fn((): boolean => {
      return true;
    }),
  };
}

describe("the data migrations record the version whose migrations completed", () => {
  beforeEach(() => {
    dataMigrations.length = 0;
    findBy.mockReset();
    findOneBy.mockReset();
    create.mockReset();
    record.mockClear();

    findBy.mockResolvedValue([]);
    findOneBy.mockResolvedValue(null);
    create.mockResolvedValue(undefined);
  });

  test("when nothing is pending, on the connected database", async () => {
    dataMigrations.push(buildMigration("one"));
    findBy.mockResolvedValue([{ name: "one", executed: true }]);

    await RunDatabaseMigrations();

    expect(record).toHaveBeenCalledTimes(1);
    expect(record.mock.calls[0]![0]).toBe(dataSource);
  });

  test("once all that was pending ran, after the last of them", async () => {
    const one: FakeMigration = buildMigration("one");
    const two: FakeMigration = buildMigration("two");
    dataMigrations.push(one, two);

    two.migrate.mockImplementation(async (): Promise<void> => {
      expect(record).not.toHaveBeenCalled();
    });

    await RunDatabaseMigrations();

    expect(one.migrate).toHaveBeenCalledTimes(1);
    expect(two.migrate).toHaveBeenCalledTimes(1);
    expect(record).toHaveBeenCalledTimes(1);
    expect(record.mock.calls[0]![0]).toBe(dataSource);
  });

  test("never when one failed: that version's migrations are not complete", async () => {
    dataMigrations.push(buildMigration("one"), buildMigration("two", true));

    await expect(RunDatabaseMigrations()).rejects.toThrow(/two/);

    expect(record).not.toHaveBeenCalled();
  });
});
