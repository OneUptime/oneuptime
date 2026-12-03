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
 * The network flow table and the traffic controllers report kept each row a
 * fixed number of days, to the second: a day's rows expired across a whole
 * day, and ClickHouse rewrote the day's partition six times while they did
 * (#12224). Rounded up to the first midnight after, the rows received on
 * one day expire together, and a part of them is dropped whole. The models
 * declare the rounded TTL; this migration gives it to the tables an
 * existing install already has, because boot schema-sync never changes a
 * TTL.
 *
 * What is pinned:
 *
 *   - which tables it changes, and that the TTL each gets is the one its
 *     model declares: flows counted from when they arrived and lined up
 *     with the day they started, controller traffic from its window;
 *   - the statement: the local storage table, ON CLUSTER, MODIFY TTL and
 *     nothing else - no ttl_only_drop_parts - through the migration
 *     connection, with materialize_ttl_after_modify = 0, so no part is
 *     rewritten when it runs;
 *   - a table that does not exist is skipped, every table is tried even
 *     after one fails, and then the migration fails naming the table;
 *   - it is safe to run again, its rollback does nothing, it runs on the
 *     clustered schema instead of being baselined, and its place in the
 *     chain.
 *
 * RoundTtlToDayOnNetworkTrafficTablesClickhouse.test.ts runs it against a
 * real ClickHouse server.
 */

jest.mock("Common/Server/Services/MetricService", () => {
  return {
    __esModule: true,
    default: { execute: jest.fn() },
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
import NetworkFlow from "Common/Models/AnalyticsModels/NetworkFlow";
import NetworkTrafficUsage from "Common/Models/AnalyticsModels/NetworkTrafficUsage";
import { MigrationExecuteOptions } from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";
import logger from "Common/Server/Utils/Logger";
import { NETWORK_FLOW_RETENTION_IN_DAYS } from "Common/Types/NetFlow/NetworkFlowRetention";
import ClickHouseMigrationUtil from "../../../FeatureSet/Workers/DataMigrations/ClickHouseMigrationUtil";
import DataMigrationBase from "../../../FeatureSet/Workers/DataMigrations/DataMigrationBase";
import { ModifyTtlWithoutRewriteOptions } from "../../../FeatureSet/Workers/DataMigrations/RoundTtlToDayOnMixedRetentionTables";
import RoundTtlToDayOnNetworkTrafficTables, {
  DAY_ROUNDED_NETWORK_TTL_MODELS,
} from "../../../FeatureSet/Workers/DataMigrations/RoundTtlToDayOnNetworkTrafficTables";

type MockFunction = ReturnType<typeof jest.fn>;
type MockSpy = ReturnType<typeof jest.spyOn>;

const metricService: { execute: MockFunction } = MetricService as unknown as {
  execute: MockFunction;
};

const migrationUtil: { tableExists: MockFunction } =
  ClickHouseMigrationUtil as unknown as { tableExists: MockFunction };

const CLUSTER_ENV_KEY: string = "CLICKHOUSE_CLUSTER_NAME";

const MIGRATION_NAME: string = "RoundTtlToDayOnNetworkTrafficTables";

// The TTLs, written out: a change to RetentionTtl has to come through here.
const FLOW_TTL: string =
  "toStartOfDay(toDateTime(ingestedAt) + INTERVAL 30 DAY + toIntervalSecond(least(greatest(dateDiff('second', ingestedAt, flowStartAt), 0), 86400))) + INTERVAL 1 DAY DELETE";

const USAGE_TTL: string =
  "toStartOfDay(toDateTime(windowStartAt) + INTERVAL 31 DAY) + INTERVAL 1 DAY DELETE";

const EXPECTED_STATEMENTS: Array<string> = [
  `ALTER TABLE NetworkFlowV1Local ON CLUSTER 'oneuptime' MODIFY TTL ${FLOW_TTL}`,
  `ALTER TABLE NetworkTrafficUsageV1Local ON CLUSTER 'oneuptime' MODIFY TTL ${USAGE_TTL}`,
];

type ModelType = { new (): AnalyticsBaseModel };

const MODELS: Array<{
  tableName: string;
  modelType: ModelType;
  ttl: string;
}> = [
  { tableName: "NetworkFlowV1", modelType: NetworkFlow, ttl: FLOW_TTL },
  {
    tableName: "NetworkTrafficUsageV1",
    modelType: NetworkTrafficUsage,
    ttl: USAGE_TTL,
  },
];

let savedClusterName: string | undefined;
let missingTables: Set<string>;
let tablesWhoseExistenceCheckFails: Map<string, unknown>;
let tablesWhoseAlterFails: Map<string, unknown>;
let events: Array<string>;
let infoSpy: MockSpy;
let errorSpy: MockSpy;

// The statements the migration issued, in order.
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
    await new RoundTtlToDayOnNetworkTrafficTables().migrate();
  } catch (err) {
    return err as Error;
  }

  throw new Error("expected the migration to fail");
}

beforeEach(() => {
  savedClusterName = process.env[CLUSTER_ENV_KEY];
  delete process.env[CLUSTER_ENV_KEY];

  missingTables = new Set<string>();
  tablesWhoseExistenceCheckFails = new Map<string, unknown>();
  tablesWhoseAlterFails = new Map<string, unknown>();
  events = [];

  metricService.execute.mockReset();
  metricService.execute.mockImplementation(
    async (statement: unknown): Promise<void> => {
      const table: string = tableOf(statement as string);
      events.push(`alter ${table}`);

      if (tablesWhoseAlterFails.has(table)) {
        throw tablesWhoseAlterFails.get(table);
      }
    },
  );

  migrationUtil.tableExists.mockReset();
  migrationUtil.tableExists.mockImplementation(
    async (table: unknown): Promise<boolean> => {
      events.push(`exists ${table as string}`);

      if (tablesWhoseExistenceCheckFails.has(table as string)) {
        throw tablesWhoseExistenceCheckFails.get(table as string);
      }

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

describe("RoundTtlToDayOnNetworkTrafficTables", () => {
  describe("what it is", () => {
    test("is a data migration recorded under its own name", () => {
      const migration: RoundTtlToDayOnNetworkTrafficTables =
        new RoundTtlToDayOnNetworkTrafficTables();

      expect(migration).toBeInstanceOf(DataMigrationBase);

      // The runner records it by this name: renaming it would run it again.
      expect(migration.name).toBe(MIGRATION_NAME);
    });

    test("runs on the clustered schema instead of being baselined", () => {
      /*
       * The analytics schema is always a cluster, and the runner records a
       * migration that opts out as executed without running it - which
       * would leave every existing install on the old TTL for good.
       */
      expect(
        new RoundTtlToDayOnNetworkTrafficTables().runsInClusterMode(),
      ).toBe(true);
    });

    test("changes exactly the flow table and the traffic controllers report", () => {
      expect(
        DAY_ROUNDED_NETWORK_TTL_MODELS.map((modelType: ModelType): string => {
          return new modelType().tableName;
        }),
      ).toEqual(["NetworkFlowV1", "NetworkTrafficUsageV1"]);
    });

    test.each(MODELS)(
      "gives $tableName the TTL its model declares - so a repaired install ends up like a fresh one",
      ({
        tableName,
        modelType,
        ttl,
      }: {
        tableName: string;
        modelType: ModelType;
        ttl: string;
      }) => {
        const model: AnalyticsBaseModel = new modelType();

        expect(model.tableName).toBe(tableName);
        expect(model.ttlExpression).toBe(ttl);
        expect(DAY_ROUNDED_NETWORK_TTL_MODELS).toContain(modelType);
      },
    );

    test("keeps a flow the days the record of processing declares, counted from when it arrived", () => {
      expect(NETWORK_FLOW_RETENTION_IN_DAYS).toBe(30);
      expect(new NetworkFlow().ttlExpression).toContain(
        `toDateTime(ingestedAt) + INTERVAL ${NETWORK_FLOW_RETENTION_IN_DAYS} DAY`,
      );
      // Lined up with the day a flow started, which the table is partitioned on.
      expect(new NetworkFlow().partitionKey).toBe("toYYYYMMDD(flowStartAt)");
      expect(new NetworkFlow().ttlExpression).toContain(
        "dateDiff('second', ingestedAt, flowStartAt)",
      );
    });
  });

  describe("the statements", () => {
    test("modify the TTL of each local storage table, ON CLUSTER", async () => {
      await new RoundTtlToDayOnNetworkTrafficTables().migrate();

      expect(executedStatements()).toEqual(EXPECTED_STATEMENTS);
    });

    test("are what getStatement renders for each model", async () => {
      await new RoundTtlToDayOnNetworkTrafficTables().migrate();

      expect(executedStatements()).toEqual(
        DAY_ROUNDED_NETWORK_TTL_MODELS.map((modelType: ModelType): string => {
          return RoundTtlToDayOnNetworkTrafficTables.getStatement(
            new modelType(),
          );
        }),
      );
    });

    test("never alter the Distributed table the app writes through", async () => {
      await new RoundTtlToDayOnNetworkTrafficTables().migrate();

      for (const statement of executedStatements()) {
        expect(tableOf(statement)).toMatch(/Local$/);

        for (const { tableName } of MODELS) {
          expect(statement).not.toContain(`ALTER TABLE ${tableName} `);
        }
      }
    });

    test("change the TTL and nothing else: no MATERIALIZE, no DELETE WHERE, no settings", async () => {
      await new RoundTtlToDayOnNetworkTrafficTables().migrate();

      for (const statement of executedStatements()) {
        expect(statement).toMatch(
          /^ALTER TABLE \w+ ON CLUSTER '[^']+' MODIFY TTL [^;]+ DELETE$/,
        );
        expect(statement).not.toMatch(
          /MATERIALIZE|REMOVE TTL|MODIFY SETTING|SETTINGS|ttl_only_drop_parts|DROP|DELETE WHERE/,
        );
      }
    });

    test("go through the migration connection, without materializing the new TTL, which would rewrite every part of the flow table now", async () => {
      await new RoundTtlToDayOnNetworkTrafficTables().migrate();

      expect(metricService.execute).toHaveBeenCalledTimes(2);

      for (const call of metricService.execute.mock.calls) {
        expect(call[1]).toBe(ModifyTtlWithoutRewriteOptions);
      }

      expect(
        ModifyTtlWithoutRewriteOptions.clickhouseSettings?.[
          "materialize_ttl_after_modify"
        ],
      ).toBe(0);
      expect(ModifyTtlWithoutRewriteOptions.useMigrationConnection).toBe(true);
      expect(
        ModifyTtlWithoutRewriteOptions.clickhouseSettings?.[
          "distributed_ddl_output_mode"
        ],
      ).toBe("null_status_on_timeout");
      expect(MigrationExecuteOptions.clickhouseSettings).not.toHaveProperty(
        "materialize_ttl_after_modify",
      );
    });

    test("follow CLICKHOUSE_CLUSTER_NAME", async () => {
      process.env[CLUSTER_ENV_KEY] = "telemetry_cluster";

      await new RoundTtlToDayOnNetworkTrafficTables().migrate();

      expect(executedStatements()).toEqual(
        EXPECTED_STATEMENTS.map((statement: string): string => {
          return statement.replace("'oneuptime'", "'telemetry_cluster'");
        }),
      );
    });

    test("log each table it changed", async () => {
      await new RoundTtlToDayOnNetworkTrafficTables().migrate();

      expect(loggedMessages(infoSpy)).toEqual([
        `${MIGRATION_NAME}: rounded the TTL of NetworkFlowV1Local up to the day`,
        `${MIGRATION_NAME}: rounded the TTL of NetworkTrafficUsageV1Local up to the day`,
      ]);
      expect(errorSpy).not.toHaveBeenCalled();
    });
  });

  describe("which tables it touches", () => {
    test("checks that each local table exists right before altering it", async () => {
      await new RoundTtlToDayOnNetworkTrafficTables().migrate();

      expect(events).toEqual([
        "exists NetworkFlowV1Local",
        "alter NetworkFlowV1Local",
        "exists NetworkTrafficUsageV1Local",
        "alter NetworkTrafficUsageV1Local",
      ]);
    });

    test("skips a table that does not exist, and still changes the other", async () => {
      missingTables.add("NetworkFlowV1Local");

      await new RoundTtlToDayOnNetworkTrafficTables().migrate();

      expect(executedStatements()).toEqual([EXPECTED_STATEMENTS[1]]);
      expect(loggedMessages(infoSpy)).toContain(
        `${MIGRATION_NAME}: NetworkFlowV1Local does not exist; nothing to change.`,
      );
      expect(errorSpy).not.toHaveBeenCalled();
    });

    test("does nothing, and succeeds, where neither exists yet", async () => {
      for (const { tableName } of MODELS) {
        missingTables.add(`${tableName}Local`);
      }

      await expect(
        new RoundTtlToDayOnNetworkTrafficTables().migrate(),
      ).resolves.toBeUndefined();

      expect(metricService.execute).not.toHaveBeenCalled();
      expect(migrationUtil.tableExists).toHaveBeenCalledTimes(2);
    });

    test("never asks about, or alters, any other table", async () => {
      await new RoundTtlToDayOnNetworkTrafficTables().migrate();

      const touched: Array<string> = [
        ...migrationUtil.tableExists.mock.calls.map(
          (call: Array<unknown>): string => {
            return call[0] as string;
          },
        ),
        ...executedStatements().map(tableOf),
      ];

      expect(Array.from(new Set(touched)).sort()).toEqual([
        "NetworkFlowV1Local",
        "NetworkTrafficUsageV1Local",
      ]);
    });
  });

  describe("when a table cannot be changed", () => {
    test("keeps going, then fails naming the table and why", async () => {
      tablesWhoseAlterFails.set(
        "NetworkFlowV1Local",
        new Error("Code: 497. Not enough privileges"),
      );

      const error: Error = await migrationError();

      // The table after the failed one was still changed.
      expect(executedStatements()).toEqual(EXPECTED_STATEMENTS);

      expect(error.message).toBe(
        `${MIGRATION_NAME}: could not round the TTL of NetworkFlowV1Local: Code: 497. Not enough privileges`,
      );
    });

    test("names every table that failed", async () => {
      tablesWhoseAlterFails.set("NetworkFlowV1Local", new Error("first"));
      tablesWhoseAlterFails.set(
        "NetworkTrafficUsageV1Local",
        new Error("second"),
      );

      const error: Error = await migrationError();

      expect(executedStatements()).toEqual(EXPECTED_STATEMENTS);
      expect(error.message).toBe(
        `${MIGRATION_NAME}: could not round the TTL of NetworkFlowV1Local: first; NetworkTrafficUsageV1Local: second`,
      );
    });

    test("treats a failed existence check as a failure, not as a missing table", async () => {
      tablesWhoseExistenceCheckFails.set(
        "NetworkTrafficUsageV1Local",
        new Error("Timeout error."),
      );

      const error: Error = await migrationError();

      expect(executedStatements()).toEqual([EXPECTED_STATEMENTS[0]]);
      expect(error.message).toBe(
        `${MIGRATION_NAME}: could not round the TTL of NetworkTrafficUsageV1Local: Timeout error.`,
      );
    });

    test("reports a rejection that is not an Error", async () => {
      tablesWhoseAlterFails.set("NetworkFlowV1Local", "socket hang up");

      const error: Error = await migrationError();

      expect(error).toBeInstanceOf(Error);
      expect(error.message).toBe(
        `${MIGRATION_NAME}: could not round the TTL of NetworkFlowV1Local: socket hang up`,
      );
    });

    test("logs the failure, and does not claim to have changed that table", async () => {
      const cause: Error = new Error("boom");
      tablesWhoseAlterFails.set("NetworkFlowV1Local", cause);

      await migrationError();

      expect(loggedMessages(errorSpy)).toContain(
        `${MIGRATION_NAME}: failed on NetworkFlowV1Local:`,
      );
      expect(errorSpy).toHaveBeenCalledWith(cause);
      expect(loggedMessages(infoSpy)).not.toContain(
        `${MIGRATION_NAME}: rounded the TTL of NetworkFlowV1Local up to the day`,
      );
      expect(loggedMessages(infoSpy)).toContain(
        `${MIGRATION_NAME}: rounded the TTL of NetworkTrafficUsageV1Local up to the day`,
      );
    });
  });

  describe("running again, and rolling back", () => {
    test("is idempotent: a second run issues the same statements again", async () => {
      await new RoundTtlToDayOnNetworkTrafficTables().migrate();
      await new RoundTtlToDayOnNetworkTrafficTables().migrate();

      expect(executedStatements()).toEqual([
        ...EXPECTED_STATEMENTS,
        ...EXPECTED_STATEMENTS,
      ]);
    });

    test("a run that failed succeeds when retried", async () => {
      tablesWhoseAlterFails.set(
        "NetworkTrafficUsageV1Local",
        new Error("Timeout error."),
      );

      await migrationError();

      tablesWhoseAlterFails.clear();
      metricService.execute.mockClear();

      await expect(
        new RoundTtlToDayOnNetworkTrafficTables().migrate(),
      ).resolves.toBeUndefined();
      expect(executedStatements()).toEqual(EXPECTED_STATEMENTS);
    });

    test("rollback puts nothing back", async () => {
      await expect(
        new RoundTtlToDayOnNetworkTrafficTables().rollback(),
      ).resolves.toBeUndefined();

      expect(metricService.execute).not.toHaveBeenCalled();
      expect(migrationUtil.tableExists).not.toHaveBeenCalled();
    });
  });

  describe("its place in the migration chain", () => {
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

    test("runs after the migrations that changed these tables before, and before the two slots kept last", () => {
      const position: number = registered.indexOf(MIGRATION_NAME);

      for (const earlier of [
        "AddInterfaceIndexColumnsToNetworkFlow",
        "AddNetworkTrafficUsageUplinkHealthColumns",
        "RoundTtlToDayOnMixedRetentionTables",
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
