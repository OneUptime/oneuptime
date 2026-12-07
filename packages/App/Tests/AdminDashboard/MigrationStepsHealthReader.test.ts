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
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "Common/Types/InstallationHealth/InstallationHealth";
import {
  INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_FIX,
  INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_WORDS,
} from "Common/Types/InstallationHealth/MigrationStepsHealth";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import OneUptimeDate from "Common/Types/Date";
import { ServerInstallKind } from "Common/Types/ServerSetup/ServerSetupChecklist";

/*
 * THE CLICKHOUSE SCHEMA SYNC AND THE STARTUP MIGRATIONS, AS THE MIGRATIONS
 * PAGE AND ONEUPTIME HEALTH READ THEM (#12891).
 *
 * 18.4.0's migrate Job synced ClickHouse's schema: a column of a per-minute
 * aggregate table kept an older type, so the view that fills it was left
 * out - and a startup migration failed on the pods' start. Each used to
 * report to the log alone. Now the Migrations page lists both, from
 * PostgreSQL, and Health has a finding for each: the drift to look at, and
 * the startup migration to fix.
 */

jest.mock("Common/Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/EnvironmentConfig",
  ) as Record<string, unknown>;

  return { ...actual, __esModule: true, AppVersion: "18.4.0" };
});

// 18.4.0's schema migrations, every one applied.
const SCHEMA_MIGRATIONS: Array<string> = [
  "InitialMigration1717678334852",
  "AddMigrationFailureTable1783523076215",
];

interface Database {
  // MigrationFailure's rows, by runner.
  failures: Record<string, JSONArray>;
  // ClickhouseSchemaSync's latest row; left out, the table is not there yet.
  sync?: JSONObject | undefined;
  // How many of the build's data migrations have not run.
  dataMigrationsLeft: number;
}

// The latest sync, as PostgreSQL hands its row.
function syncRow(overrides: JSONObject = {}): JSONObject {
  return {
    appVersion: "18.4.0",
    hostName: "oneuptime-migrate-7-x2k9q",
    status: "Done",
    errorMessage: null,
    issues: [
      {
        kind: "ColumnType",
        table: "MetricItemAggMV1m",
        column: "p99",
        view: null,
        telemetry: null,
        expectedType: "AggregateFunction(quantileBFloat16(0.99), Float64)",
        actualType: "AggregateFunction(quantile(0.99), Float64)",
        isAggregate: true,
        reason: null,
      },
    ],
    syncedAt: new Date("2026-12-04T11:58:00.000Z"),
    ...overrides,
  };
}

const STARTUP_FAILURE: JSONObject = {
  migrationName: "SeedGlobalLlmProviderFromEnvironment",
  errorMessage: "GLOBAL_LLM_PROVIDER_TYPE is not a provider OneUptime knows",
  errorStack: null,
  attemptedAt: new Date("2026-12-04T11:30:00.000Z"),
  hostName: "oneuptime-app-6d9f-2xk",
  appVersion: "18.4.0",
};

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
      return SCHEMA_MIGRATIONS.map(
        (name: string, index: number): JSONObject => {
          return { name: name, timestamp: String(index + 1) };
        },
      );
    }

    if (sql.includes('FROM "MigrationFailure"')) {
      return database.failures[String(parameters?.[0])] || [];
    }

    if (sql.includes('FROM "MigrationRun"')) {
      return [];
    }

    if (sql.includes('FROM "ClickhouseSchemaSync"')) {
      if (!database.sync) {
        throw new Error('relation "ClickhouseSchemaSync" does not exist');
      }

      return [database.sync];
    }

    if (sql.includes('FROM "DataMigrations"')) {
      return DataMigrationsList.slice(
        0,
        DataMigrationsList.length - database.dataMigrationsLeft,
      ).map((migration: { name: string }): JSONObject => {
        return { name: migration.name, executedAt: null };
      });
    }

    throw new Error(`Not expected: ${sql}`);
  };

  jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue({
    isInitialized: true,
    query: query,
  } as unknown as ReturnType<typeof PostgresAppInstance.getDataSource>);
}

function readers(): InstallationHealthReaders {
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
      return {
        installKind: ServerInstallKind.Kubernetes,
        queuesWorkedHere: [],
      };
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

async function findingsOf(
  database: Database,
): Promise<Array<InstallationHealthFinding>> {
  useDatabase(database);

  return InstallationHealthUtil.evaluate(
    await getInstallationHealthFacts(readers()),
  );
}

function findingOf(
  findings: Array<InstallationHealthFinding>,
  id: InstallationHealthFindingId,
): InstallationHealthFinding | undefined {
  return findings.find((finding: InstallationHealthFinding): boolean => {
    return finding.id === id;
  });
}

beforeEach(() => {
  jest
    .spyOn(SchemaMigrationList, "getNames")
    .mockResolvedValue(SCHEMA_MIGRATIONS);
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

describe("the Migrations page's answer", () => {
  test("has the latest ClickHouse schema sync and the startup migrations that failed", async () => {
    useDatabase({
      failures: { StartupMigration: [STARTUP_FAILURE] },
      sync: syncRow(),
      dataMigrationsLeft: 0,
    });

    const status: JSONObject =
      await DEFAULT_INSTALLATION_HEALTH_READERS.migrations();

    expect(status["clickhouseSchema"]).toMatchObject({
      appVersion: "18.4.0",
      status: "Done",
      issues: [
        {
          kind: "ColumnType",
          table: "MetricItemAggMV1m",
          column: "p99",
        },
      ],
      syncedAt: "2026-12-04T11:58:00.000Z",
    });
    expect(status["startupMigrations"]).toEqual({
      recentFailures: [
        {
          migrationName: "SeedGlobalLlmProviderFromEnvironment",
          errorMessage:
            "GLOBAL_LLM_PROVIDER_TYPE is not a provider OneUptime knows",
          errorStack: null,
          attemptedAt: "2026-12-04T11:30:00.000Z",
          hostName: "oneuptime-app-6d9f-2xk",
          appVersion: "18.4.0",
        },
      ],
    });
  });

  test("before ClickhouseSchemaSync exists: no sync, and the page reads as before", async () => {
    useDatabase({ failures: {}, dataMigrationsLeft: 0 });

    const status: JSONObject =
      await DEFAULT_INSTALLATION_HEALTH_READERS.migrations();

    expect(status["clickhouseSchema"]).toBe(null);
    expect(status["startupMigrations"]).toEqual({ recentFailures: [] });
    expect((status["postgres"] as JSONObject)["isUpToDate"]).toBe(true);
  });
});

describe("OneUptime Health", () => {
  test("warns of a ClickHouse column whose type differs, naming the table, the column and both types; no data migration left, the fix says so", async () => {
    const finding: InstallationHealthFinding | undefined = findingOf(
      await findingsOf({
        failures: {},
        sync: syncRow(),
        dataMigrationsLeft: 0,
      }),
      InstallationHealthFindingId.ClickhouseSchemaDrift,
    );

    expect(finding).toMatchObject({
      level: InstallationHealthLevel.Warn,
      words:
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.ClickhouseSchemaDrift
        ].words,
      fix: INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.ClickhouseSchemaDrift
      ].fix,
      adminPath: "/admin/health/migrations",
    });
    expect(finding!.sentence).toBe(
      "ClickHouse's MetricItemAggMV1m.p99 is AggregateFunction(quantile(0.99), Float64), where the model of 18.4.0 has AggregateFunction(quantileBFloat16(0.99), Float64). The ClickHouse schema sync adds what is missing but never changes a column's type, so it stays so until a data migration changes it.",
    );
  });

  test("while data migrations of the release are left to run, the fix says one of them may change it", async () => {
    const finding: InstallationHealthFinding | undefined = findingOf(
      await findingsOf({
        failures: {},
        sync: syncRow(),
        dataMigrationsLeft: 1,
      }),
      InstallationHealthFindingId.ClickhouseSchemaDrift,
    );

    expect(finding?.fix).toBe(
      INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_FIX.dataMigrationsLeft,
    );
  });

  test("names a view the sync left out, with the telemetry that stops filling, before the column", async () => {
    const finding: InstallationHealthFinding | undefined = findingOf(
      await findingsOf({
        failures: {},
        sync: syncRow({
          issues: [
            ...((syncRow()["issues"] as JSONArray) || []),
            {
              kind: "ViewLeftOut",
              table: "MetricItemAggMV1m",
              column: null,
              view: "MetricItemAggMV1mMV",
              telemetry: "Metric 1-Minute Aggregates",
              expectedType: null,
              actualType: null,
              isAggregate: true,
              reason: null,
            },
          ],
        }),
        dataMigrationsLeft: 0,
      }),
      InstallationHealthFindingId.ClickhouseSchemaDrift,
    );

    expect(finding?.words).toBe(
      INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_WORDS.viewLeftOut,
    );
    expect(finding!.sentence).toBe(
      "The materialized view MetricItemAggMV1mMV is missing, so Metric 1-Minute Aggregates stop filling: its table MetricItemAggMV1m has aggregate columns of an older type, and the ClickHouse schema sync of 18.4.0 does not create a view it cannot fill.",
    );
  });

  test("a sync that found nothing, or none yet, is no finding", async () => {
    for (const sync of [syncRow({ issues: [] }), undefined]) {
      expect(
        findingOf(
          await findingsOf({ failures: {}, sync: sync, dataMigrationsLeft: 0 }),
          InstallationHealthFindingId.ClickhouseSchemaDrift,
        ),
      ).toBeUndefined();
    }
  });

  test("a startup migration that failed is a finding to fix, naming it, when, and its error", async () => {
    const findings: Array<InstallationHealthFinding> = await findingsOf({
      failures: { StartupMigration: [STARTUP_FAILURE] },
      dataMigrationsLeft: 0,
    });
    const finding: InstallationHealthFinding | undefined = findingOf(
      findings,
      InstallationHealthFindingId.StartupMigrationFailed,
    );

    expect(finding).toMatchObject({
      level: InstallationHealthLevel.Fix,
      times: { time: "2026-12-04T11:30:00.000Z" },
      adminPath: "/admin/health/migrations",
    });
    expect(finding!.sentence).toBe(
      "The startup migration SeedGlobalLlmProviderFromEnvironment failed on 2026-12-04 11:30 UTC, so what it applies from the environment did not apply. The error: GLOBAL_LLM_PROVIDER_TYPE is not a provider OneUptime knows",
    );
    expect(finding!.fixSentence).toBe(
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.StartupMigrationFailed
      ].fix,
    );
  });

  test("once a start runs it, its failure is gone, and so is the finding", async () => {
    expect(
      findingOf(
        await findingsOf({ failures: {}, dataMigrationsLeft: 0 }),
        InstallationHealthFindingId.StartupMigrationFailed,
      ),
    ).toBeUndefined();
  });
});
