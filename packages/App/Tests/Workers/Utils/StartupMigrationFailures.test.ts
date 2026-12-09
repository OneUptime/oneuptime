import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A STARTUP MIGRATION THAT FAILS IS KEPT UNTIL A LATER START RUNS IT (#12891).
 *
 * Startup migrations apply settings from the environment on every start,
 * and one that throws is skipped so the start goes on: it used to be
 * logged alone, and a setting silently did not apply. Its failure is now
 * recorded in MigrationFailure (StartupMigration), for the Migrations page
 * and OneUptime Health, and cleared once it runs. The list, the lock and
 * the failure log are stand-ins.
 */

/*
 * `any` rather than jest.Mock: driven through @jest/globals, whose Mock<>
 * generics do not line up with the ambient @types/jest ones.
 */
interface FakeMigration {
  name: string;
  migrate: any;
}

const startupMigrations: Array<FakeMigration> = [];

jest.mock("../../../FeatureSet/Workers/StartupMigrations/Index", () => {
  return { __esModule: true, default: startupMigrations };
});

const dataSource: unknown = { isInitialized: true };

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

jest.mock("Common/Server/Utils/Database/PostgresAdvisoryLock", () => {
  return {
    __esModule: true,
    withPostgresAdvisoryLock: async (
      _dataSource: unknown,
      _options: unknown,
      run: () => Promise<void>,
    ): Promise<void> => {
      await run();
    },
  };
});

const recordMigrationFailure: any = jest.fn();
const clearMigrationFailures: any = jest.fn();

jest.mock("Common/Server/Utils/Database/MigrationFailureLog", () => {
  return {
    __esModule: true,
    MigrationFailureType: { StartupMigration: "StartupMigration" },
    recordMigrationFailure: (...args: Array<unknown>): unknown => {
      return recordMigrationFailure(...args);
    },
    clearMigrationFailures: (...args: Array<unknown>): unknown => {
      return clearMigrationFailures(...args);
    },
  };
});

import RunStartupMigrations from "../../../FeatureSet/Workers/Utils/StartupMigration";
import logger from "Common/Server/Utils/Logger";

function migration(name: string, error?: Error): FakeMigration {
  return {
    name: name,
    migrate: jest.fn(async (): Promise<void> => {
      if (error) {
        throw error;
      }
    }),
  };
}

beforeEach(() => {
  startupMigrations.length = 0;
  recordMigrationFailure.mockReset();
  recordMigrationFailure.mockResolvedValue(true);
  clearMigrationFailures.mockReset();
  clearMigrationFailures.mockResolvedValue(undefined);
  jest.spyOn(logger, "error").mockImplementation((): void => {
    return undefined;
  });
  jest.spyOn(logger, "info").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the startup migrations' failures", () => {
  test("one that throws is recorded, with its error, and the others still run; one that runs clears what an earlier start recorded", async () => {
    const error: Error = new Error(
      "GLOBAL_LLM_PROVIDER_TYPE is not a provider OneUptime knows",
    );

    startupMigrations.push(
      migration("SeedGlobalLlmProviderFromEnvironment", error),
      migration("CreateFirstAdminFromConfiguration"),
    );

    await RunStartupMigrations();

    expect(startupMigrations[1]!.migrate).toHaveBeenCalledTimes(1);
    expect(recordMigrationFailure).toHaveBeenCalledTimes(1);
    expect(recordMigrationFailure).toHaveBeenCalledWith(dataSource, {
      migrationName: "SeedGlobalLlmProviderFromEnvironment",
      migrationType: "StartupMigration",
      error: error,
    });
    expect(clearMigrationFailures).toHaveBeenCalledTimes(1);
    expect(clearMigrationFailures).toHaveBeenCalledWith(dataSource, {
      migrationName: "CreateFirstAdminFromConfiguration",
      migrationType: "StartupMigration",
    });
  });

  test("a start that runs it again clears it: the finding lasts until then", async () => {
    startupMigrations.push(migration("SeedGlobalLlmProviderFromEnvironment"));

    await RunStartupMigrations();

    expect(recordMigrationFailure).not.toHaveBeenCalled();
    expect(clearMigrationFailures).toHaveBeenCalledWith(dataSource, {
      migrationName: "SeedGlobalLlmProviderFromEnvironment",
      migrationType: "StartupMigration",
    });
  });
});
