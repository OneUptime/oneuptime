import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * A lightweight DELETE marks rows deleted rather than rewriting their parts
 * (RowDeletion, #12235), but ClickHouse refuses one on a table with
 * projections unless the table says what to do with them. This migration
 * sets lightweight_mutation_projection_mode = 'rebuild' on those tables,
 * where the server has the setting.
 *
 * What is pinned:
 *
 *   - which tables it sets: every model with a projection, and no other;
 *   - the statement: the local storage table (where the setting lives), ON
 *     CLUSTER (each replica changes only its own copy), that setting and
 *     nothing else, through the migration connection;
 *   - a server without the setting (ClickHouse 24.8) is left as it is,
 *     and a table that does not exist is skipped;
 *   - every table is tried even after one fails, and then the migration
 *     fails naming the table, so the next run tries again;
 *   - it runs on the clustered schema instead of being baselined, and its
 *     rollback does nothing.
 *
 * LightweightDeletesKeeperClickhouse.test.ts runs it against clusters of
 * ClickHouse 24.8 and 26.7.
 */

jest.mock("Common/Server/Services/MetricService", () => {
  return {
    __esModule: true,
    default: { execute: jest.fn(), executeQuery: jest.fn() },
  };
});

jest.mock(
  "../../../FeatureSet/Workers/DataMigrations/ClickHouseMigrationUtil",
  () => {
    return {
      __esModule: true,
      default: { tableExists: jest.fn() },
    };
  },
);

import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import AnalyticsModels from "Common/Models/AnalyticsModels/Index";
import { MigrationExecuteOptions } from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";
import logger from "Common/Server/Utils/Logger";
import ClickHouseMigrationUtil from "../../../FeatureSet/Workers/DataMigrations/ClickHouseMigrationUtil";
import DataMigrationBase from "../../../FeatureSet/Workers/DataMigrations/DataMigrationBase";
import LetLightweightDeletesRebuildProjections, {
  LIGHTWEIGHT_DELETE_PROJECTION_MODE,
  getProjectedModels,
} from "../../../FeatureSet/Workers/DataMigrations/LetLightweightDeletesRebuildProjections";

type MockFunction = ReturnType<typeof jest.fn>;
type MockSpy = ReturnType<typeof jest.spyOn>;
type ModelType = { new (): AnalyticsBaseModel };

const metricService: { execute: MockFunction; executeQuery: MockFunction } =
  MetricService as unknown as {
    execute: MockFunction;
    executeQuery: MockFunction;
  };

const migrationUtil: { tableExists: MockFunction } =
  ClickHouseMigrationUtil as unknown as { tableExists: MockFunction };

const CLUSTER_ENV_KEY: string = "CLICKHOUSE_CLUSTER_NAME";

const PROJECTED_TABLES: Array<string> = [
  "LogItemV3",
  "SpanItemV3",
  "RumProductAnalyticsEventV1",
  "SecurityEventItemV1",
];

const EXPECTED_STATEMENTS: Array<string> = PROJECTED_TABLES.map(
  (table: string): string => {
    return `ALTER TABLE ${table}Local ON CLUSTER 'oneuptime' MODIFY SETTING lightweight_mutation_projection_mode = 'rebuild'`;
  },
);

let savedClusterName: string | undefined;
let serverHasTheSetting: boolean;
let missingTables: Set<string>;
let tablesWhoseAlterFails: Map<string, unknown>;
let infoSpy: MockSpy;
let errorSpy: MockSpy;

function executedStatements(): Array<string> {
  return metricService.execute.mock.calls.map((call: Array<unknown>) => {
    return call[0] as string;
  });
}

// The local table an ALTER statement targets.
function tableOf(statement: string): string {
  return statement.split(" ")[2] || "";
}

function loggedMessages(spy: MockSpy): Array<string> {
  return spy.mock.calls.map((call: Array<unknown>): string => {
    return typeof call[0] === "string" ? call[0] : String(call[0]);
  });
}

async function migrationError(): Promise<Error> {
  try {
    await new LetLightweightDeletesRebuildProjections().migrate();
  } catch (err) {
    return err as Error;
  }

  throw new Error("expected the migration to fail");
}

beforeEach(() => {
  savedClusterName = process.env[CLUSTER_ENV_KEY];
  delete process.env[CLUSTER_ENV_KEY];

  serverHasTheSetting = true;
  missingTables = new Set<string>();
  tablesWhoseAlterFails = new Map<string, unknown>();

  metricService.executeQuery.mockReset();
  metricService.executeQuery.mockImplementation(async () => {
    return {
      json: async () => {
        return { data: [{ found: serverHasTheSetting ? "1" : "0" }] };
      },
    };
  });

  metricService.execute.mockReset();
  metricService.execute.mockImplementation(
    async (statement: unknown): Promise<void> => {
      const table: string = tableOf(statement as string);

      if (tablesWhoseAlterFails.has(table)) {
        throw tablesWhoseAlterFails.get(table);
      }
    },
  );

  migrationUtil.tableExists.mockReset();
  migrationUtil.tableExists.mockImplementation(
    async (table: unknown): Promise<boolean> => {
      return !missingTables.has(table as string);
    },
  );

  infoSpy = jest.spyOn(logger, "info").mockImplementation(() => {
    return undefined;
  });
  errorSpy = jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined;
  });
});

afterEach(() => {
  if (savedClusterName === undefined) {
    delete process.env[CLUSTER_ENV_KEY];
  } else {
    process.env[CLUSTER_ENV_KEY] = savedClusterName;
  }

  infoSpy.mockRestore();
  errorSpy.mockRestore();
});

describe("LetLightweightDeletesRebuildProjections", () => {
  describe("what it is", () => {
    test("is a data migration recorded under its own name", () => {
      const migration: LetLightweightDeletesRebuildProjections =
        new LetLightweightDeletesRebuildProjections();

      expect(migration).toBeInstanceOf(DataMigrationBase);

      // The runner records it by this name: renaming it would run it again.
      expect(migration.name).toBe("LetLightweightDeletesRebuildProjections");
    });

    test("runs on the clustered schema instead of being baselined", () => {
      expect(
        new LetLightweightDeletesRebuildProjections().runsInClusterMode(),
      ).toBe(true);
    });

    test("sets the tables with projections: logs, spans, product analytics events and security events", () => {
      expect(
        getProjectedModels().map((modelType: ModelType): string => {
          return new modelType().tableName;
        }),
      ).toEqual(PROJECTED_TABLES);
    });

    test("leaves every table without a projection alone: ClickHouse takes a lightweight DELETE there already", () => {
      const projected: Set<ModelType> = new Set<ModelType>(
        getProjectedModels(),
      );

      for (const modelType of AnalyticsModels) {
        expect(projected.has(modelType)).toBe(
          new modelType().projections.length > 0,
        );
      }
    });

    test("rebuilds the projections, rather than dropping them", () => {
      // 'drop' would lose a projection from every part a DELETE touches, until its next merge.
      expect(LIGHTWEIGHT_DELETE_PROJECTION_MODE).toBe("rebuild");
    });
  });

  describe("the statements", () => {
    test("set lightweight_mutation_projection_mode to 'rebuild' on each local storage table, ON CLUSTER", async () => {
      await new LetLightweightDeletesRebuildProjections().migrate();

      expect(executedStatements()).toEqual(EXPECTED_STATEMENTS);
    });

    test("are what getStatement renders for each model", async () => {
      await new LetLightweightDeletesRebuildProjections().migrate();

      expect(executedStatements()).toEqual(
        getProjectedModels().map((modelType: ModelType): string => {
          return LetLightweightDeletesRebuildProjections.getStatement(
            new modelType(),
          );
        }),
      );
    });

    test("change that one setting of the local table and nothing else", async () => {
      await new LetLightweightDeletesRebuildProjections().migrate();

      for (const statement of executedStatements()) {
        expect(statement).toMatch(
          /^ALTER TABLE \w+Local ON CLUSTER '[^']+' MODIFY SETTING lightweight_mutation_projection_mode = 'rebuild'$/,
        );
      }
    });

    test("go through the migration connection", async () => {
      await new LetLightweightDeletesRebuildProjections().migrate();

      expect(metricService.execute).toHaveBeenCalledTimes(4);

      for (const call of metricService.execute.mock.calls) {
        expect(call[1]).toBe(MigrationExecuteOptions);
      }
    });

    test("follow CLICKHOUSE_CLUSTER_NAME", async () => {
      process.env[CLUSTER_ENV_KEY] = "telemetry_cluster";

      await new LetLightweightDeletesRebuildProjections().migrate();

      for (const statement of executedStatements()) {
        expect(statement).toContain(" ON CLUSTER 'telemetry_cluster' ");
      }
    });
  });

  describe("a server without the setting", () => {
    test("asks the server whether it has the setting, through the migration connection", async () => {
      await new LetLightweightDeletesRebuildProjections().migrate();

      expect(metricService.executeQuery).toHaveBeenCalledTimes(1);
      expect(metricService.executeQuery.mock.calls[0]![0]).toBe(
        "SELECT count() AS found FROM system.merge_tree_settings WHERE name = 'lightweight_mutation_projection_mode'",
      );
      expect(metricService.executeQuery.mock.calls[0]![1]).toBe(
        MigrationExecuteOptions,
      );
    });

    test("is left as it is, and the migration succeeds (ClickHouse 24.8)", async () => {
      serverHasTheSetting = false;

      await expect(
        new LetLightweightDeletesRebuildProjections().migrate(),
      ).resolves.toBeUndefined();

      expect(metricService.execute).not.toHaveBeenCalled();
      expect(migrationUtil.tableExists).not.toHaveBeenCalled();
      expect(loggedMessages(infoSpy)).toContain(
        "LetLightweightDeletesRebuildProjections: this ClickHouse has no lightweight_mutation_projection_mode; the rows of the tables with projections are deleted by the mutation, as before.",
      );
    });
  });

  describe("tables that are not there, and failures", () => {
    test("a table that does not exist is skipped", async () => {
      missingTables.add("SecurityEventItemV1Local");

      await new LetLightweightDeletesRebuildProjections().migrate();

      expect(executedStatements()).toEqual(EXPECTED_STATEMENTS.slice(0, 3));
      expect(loggedMessages(infoSpy)).toContain(
        "LetLightweightDeletesRebuildProjections: SecurityEventItemV1Local does not exist; nothing to change.",
      );
    });

    test("every table is tried after one fails, then the migration fails naming it", async () => {
      tablesWhoseAlterFails.set(
        "SpanItemV3Local",
        new Error("Timeout exceeded"),
      );

      const error: Error = await migrationError();

      expect(executedStatements()).toEqual(EXPECTED_STATEMENTS);
      expect(error.message).toBe(
        "LetLightweightDeletesRebuildProjections: could not set SpanItemV3Local: Timeout exceeded",
      );
      expect(loggedMessages(errorSpy)).toContain(
        "LetLightweightDeletesRebuildProjections: failed on SpanItemV3Local:",
      );
    });

    test("a server that cannot say whether it has the setting fails the migration, so the next run tries again", async () => {
      metricService.executeQuery.mockRejectedValue(
        new Error("Connection refused"),
      );

      await expect(
        new LetLightweightDeletesRebuildProjections().migrate(),
      ).rejects.toThrow("Connection refused");
      expect(metricService.execute).not.toHaveBeenCalled();
    });

    test("running it again sends the same statements, which change nothing more", async () => {
      await new LetLightweightDeletesRebuildProjections().migrate();
      await new LetLightweightDeletesRebuildProjections().migrate();

      expect(executedStatements()).toEqual([
        ...EXPECTED_STATEMENTS,
        ...EXPECTED_STATEMENTS,
      ]);
    });

    test("its rollback does nothing", async () => {
      await new LetLightweightDeletesRebuildProjections().rollback();

      expect(metricService.execute).not.toHaveBeenCalled();
      expect(metricService.executeQuery).not.toHaveBeenCalled();
    });
  });

  describe("its place in the migration chain", () => {
    const MIGRATION_NAME: string = "LetLightweightDeletesRebuildProjections";

    const index: string = fs
      .readFileSync(
        path.join(
          __dirname,
          "..",
          "..",
          "..",
          "FeatureSet",
          "Workers",
          "DataMigrations",
          "Index.ts",
        ),
        "utf8",
      )
      .replace(/\/\*[\s\S]*?\*\//g, " ")
      .replace(/(^|[^:])\/\/[^\n]*/g, "$1");

    const registered: Array<string> = Array.from(
      index.matchAll(/new ([A-Za-z0-9]+)\(\)/g),
    ).map((match: RegExpMatchArray): string => {
      return match[1]!;
    });

    test("is imported and registered exactly once", () => {
      expect(index).toContain(
        `import ${MIGRATION_NAME} from "./${MIGRATION_NAME}";`,
      );
      expect(
        registered.filter((name: string): boolean => {
          return name === MIGRATION_NAME;
        }),
      ).toHaveLength(1);
    });

    test("runs after the migrations that last changed the tables' projections, and before the two slots kept last", () => {
      const position: number = registered.indexOf(MIGRATION_NAME);

      for (const earlier of [
        "DropReplacedHistogramProjections",
        "DropTraceByIdAndExceptionGroupProjections",
      ]) {
        expect(registered.indexOf(earlier)).toBeGreaterThan(-1);
        expect(position).toBeGreaterThan(registered.indexOf(earlier));
      }

      expect(registered.slice(-2)).toEqual([
        "BackfillIncidentCallTranscriptSignInAccount",
        "AddAuditLogMcpClientColumns",
      ]);
      expect(position).toBeLessThan(registered.length - 2);
    });
  });
});
