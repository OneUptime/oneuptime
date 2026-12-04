import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  DEFAULT_INSTALLATION_HEALTH_READERS,
  getInstallationHealthFacts,
  InstallationHealthReaders,
} from "../../API/AdminHealth";
import DataMigrationsList from "../../FeatureSet/Workers/DataMigrations/Index";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import SchemaMigrationList from "Common/Server/Infrastructure/Postgres/SchemaMigrationList";
import logger from "Common/Server/Utils/Logger";
import InstallationHealthUtil, {
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { INSTALLATION_HEALTH_UPGRADE_STUCK_FIX } from "Common/Types/InstallationHealth/UpgradeHealth";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import OneUptimeDate from "Common/Types/Date";
import { ServerInstallKind } from "Common/Types/ServerSetup/ServerSetupChecklist";

/*
 * A KUBERNETES UPGRADE STUCK ON A FAILED MIGRATION, AS THE OLD PODS READ IT
 * (#12883).
 *
 * 18.3.0's pods serve while the 18.4.0 migrate Job applies 18.4.0's
 * migrations, and the new pods wait, unready. The Job failed on one: it
 * recorded the failure, with its release, in MigrationFailure. 18.3.0 has
 * none of its own migrations pending, so it used to read "Up to date" and
 * say nothing. Now the failure of a newer release's migration that the
 * migrations table does not have is an upgrade that stopped: a finding to
 * fix, read from PostgreSQL alone - so it is still there once Kubernetes
 * has deleted the failed Job and its log, a day later.
 */

jest.mock("Common/Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/EnvironmentConfig",
  ) as Record<string, unknown>;

  return { ...actual, __esModule: true, AppVersion: "18.3.0" };
});

// 18.3.0's schema migrations, every one applied.
const OLD_RELEASE_MIGRATIONS: Array<string> = [
  "InitialMigration1717678334852",
  "AddMigrationFailureTable1783523076215",
];

// The 18.4.0 migration the migrate Job failed on.
const NEW_RELEASE_MIGRATION: string = "AddFooIndex1809270000000";

const FAILED_AT: string = "2026-12-04T11:00:00.000Z";

interface Database {
  // The names in the migrations table.
  applied: Array<string>;
  // MigrationFailure's rows, by runner.
  failures: Record<string, JSONArray>;
}

function failureRow(overrides: JSONObject = {}): JSONObject {
  return {
    migrationName: NEW_RELEASE_MIGRATION,
    errorMessage: 'column "foo" of relation "Monitor" already exists',
    errorStack: null,
    attemptedAt: new Date(FAILED_AT),
    hostName: "oneuptime-migrate-7-x2k9q",
    appVersion: "18.4.0",
    ...overrides,
  };
}

// A PostgreSQL that answers the Migrations page's reads, and no other.
function useDatabase(database: Database): void {
  const query: (
    sql: string,
    parameters?: Array<unknown>,
  ) => Promise<unknown> = async (
    sql: string,
    parameters?: Array<unknown>,
  ): Promise<unknown> => {
    if (sql.includes("FROM migrations")) {
      return database.applied.map((name: string, index: number): JSONObject => {
        return { name: name, timestamp: String(index + 1) };
      });
    }

    if (sql.includes('FROM "MigrationFailure"')) {
      return database.failures[String(parameters?.[0])] || [];
    }

    if (sql.includes('FROM "DataMigrations"')) {
      // Every data migration of 18.3.0 has run.
      return DataMigrationsList.map(
        (migration: { name: string }): JSONObject => {
          return { name: migration.name, executedAt: null };
        },
      );
    }

    throw new Error(`Not expected: ${sql}`);
  };

  jest
    .spyOn(PostgresAppInstance, "getDataSource")
    .mockReturnValue({ query: query } as unknown as ReturnType<
      typeof PostgresAppInstance.getDataSource
    >);
}

function readers(installKind: ServerInstallKind): InstallationHealthReaders {
  return {
    isPostgresConnected: async (): Promise<boolean> => {
      return true;
    },
    isClickhouseConnected: async (): Promise<boolean> => {
      return true;
    },
    isValkeyConnected: async (): Promise<boolean> => {
      return true;
    },
    // The real reader, on the database above.
    migrations: DEFAULT_INSTALLATION_HEALTH_READERS.migrations,
    clickhouseDisks: async (): Promise<
      InstallationHealthFacts["clickhouseDisks"]
    > => {
      return [];
    },
    queues: async (): Promise<JSONArray> => {
      return [];
    },
    queueWorkers: () => {
      return { installKind: installKind, queuesWorkedHere: [] };
    },
    latestVersion: async (): Promise<string | null> => {
      return "18.4.0";
    },
    serverSetup: async () => {
      return { checks: [], openRequired: [], isHiddenForReader: false };
    },
    serverProducts: async () => {
      throw new Error("not read here");
    },
    globalProbesBehind: async () => {
      return [];
    },
    probeWorkRefusals: async () => {
      return null;
    },
  };
}

beforeEach(() => {
  jest
    .spyOn(SchemaMigrationList, "getNames")
    .mockResolvedValue(OLD_RELEASE_MIGRATIONS);
  jest
    .spyOn(OneUptimeDate, "getCurrentDate")
    .mockReturnValue(new Date("2026-12-04T12:00:00.000Z"));
  jest.spyOn(logger, "error").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the old release, while the upgrade to a newer one is stuck on a failed migration", () => {
  test("still reads its own migrations as up to date, and names the upgrade that stopped beside them", async () => {
    useDatabase({
      applied: OLD_RELEASE_MIGRATIONS,
      failures: { PostgresSchema: [failureRow()] },
    });

    const status: JSONObject =
      await DEFAULT_INSTALLATION_HEALTH_READERS.migrations();
    const postgres: JSONObject = status["postgres"] as JSONObject;

    expect(postgres["isUpToDate"]).toBe(true);
    expect((postgres["recentFailures"] as JSONArray)[0]).toMatchObject({
      migrationName: NEW_RELEASE_MIGRATION,
      appVersion: "18.4.0",
      isApplied: false,
    });
    expect(status["upgrade"]).toEqual({
      targetVersion: "18.4.0",
      state: "failed",
      migrationName: NEW_RELEASE_MIGRATION,
      reason: 'column "foo" of relation "Monitor" already exists',
      failedAt: FAILED_AT,
    });
  });

  test("OneUptime Health says so: a finding to fix that names 18.4.0, the migration and its error, from PostgreSQL alone", async () => {
    useDatabase({
      applied: OLD_RELEASE_MIGRATIONS,
      failures: { PostgresSchema: [failureRow()] },
    });

    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers(ServerInstallKind.Kubernetes),
    );
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(facts);

    expect(facts.migrations).toEqual({ pending: 0, failure: null });
    expect(findings[0]).toMatchObject({
      id: InstallationHealthFindingId.UpgradeStuck,
      level: InstallationHealthLevel.Fix,
      fix: INSTALLATION_HEALTH_UPGRADE_STUCK_FIX.kubernetes,
    });
    expect(findings[0]!.sentence).toBe(
      `The upgrade to 18.4.0 stopped: its database migration ${NEW_RELEASE_MIGRATION} failed on 2026-12-04 11:00 UTC, so OneUptime still runs 18.3.0. The error: column "foo" of relation "Monitor" already exists`,
    );
    // Its fix, not "18.4.0 is out: helm upgrade", which would start it over.
    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual([InstallationHealthFindingId.UpgradeStuck]);
  });

  test("a failed data migration of the newer release stops it too", async () => {
    useDatabase({
      applied: OLD_RELEASE_MIGRATIONS,
      failures: {
        DataMigration: [
          failureRow({
            migrationName: "MigrateFooData",
            errorMessage: "timeout",
          }),
        ],
      },
    });

    const status: JSONObject =
      await DEFAULT_INSTALLATION_HEALTH_READERS.migrations();

    expect(status["upgrade"]).toMatchObject({
      targetVersion: "18.4.0",
      migrationName: "MigrateFooData",
      reason: "timeout",
    });
  });

  test("once the migration has run - the Job ran it again - there is no upgrade stopped, failure or not", async () => {
    useDatabase({
      applied: [...OLD_RELEASE_MIGRATIONS, NEW_RELEASE_MIGRATION],
      failures: { PostgresSchema: [failureRow()] },
    });

    const status: JSONObject =
      await DEFAULT_INSTALLATION_HEALTH_READERS.migrations();

    expect(status["upgrade"]).toBe(null);

    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers(ServerInstallKind.Kubernetes),
    );

    expect(facts.upgrade).toBeUndefined();
  });

  test("a failure of 18.3.0's own, or one older than 48 hours, is no upgrade stopped", async () => {
    useDatabase({
      applied: OLD_RELEASE_MIGRATIONS,
      failures: {
        PostgresSchema: [
          failureRow({ appVersion: "18.3.0" }),
          failureRow({ attemptedAt: new Date("2026-12-02T11:00:00.000Z") }),
        ],
      },
    });

    expect(
      (await DEFAULT_INSTALLATION_HEALTH_READERS.migrations())["upgrade"],
    ).toBe(null);
  });
});
