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
 * The audit log and the per-service, -host, -Kubernetes-cluster and
 * -container minute rollups of metrics partition by month and used to drop
 * a part only once EVERY row in it had expired (ttl_only_drop_parts = 1).
 * A month merges into a few parts that span it, holding every project's
 * audit entries (kept 7 to 180 days) or every service's buckets, so a
 * 7-day audit entry stayed on disk for the rest of its month plus the
 * longest retention of that month (#12222). The models now expire rows a
 * day at a time, rounded up to the midnight after retentionDate; this
 * migration gives that to the tables an existing install already has,
 * because boot schema-sync changes neither a TTL nor a setting.
 *
 * What is pinned:
 *
 *   - which tables it changes, that each gets the TTL its model declares
 *     and loses the setting its model no longer declares, and that each
 *     still partitions by month (the partition key cannot change in place);
 *   - the statements: the local storage table, ON CLUSTER, through the
 *     migration connection; the TTL first and without materializing it
 *     (materialize_ttl_after_modify = 0 - the default would rewrite every
 *     part of each table when it runs), then the setting;
 *   - a table that does not exist is skipped, every table is tried even
 *     after one fails, a table whose TTL could not be changed keeps its
 *     setting, and then the migration fails naming each table;
 *   - it is safe to run again, its rollback does nothing, it runs on the
 *     clustered schema instead of being baselined, and its place in the
 *     chain.
 *
 * UnpinMonthPartitionsFromLongestRetentionClickhouse.test.ts runs it
 * against a real ClickHouse server.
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
import AuditLog from "Common/Models/AnalyticsModels/AuditLog";
import MetricItemAggMV1mByContainer from "Common/Models/AnalyticsModels/MetricItemAggMV1mByContainer";
import MetricItemAggMV1mByHostV2 from "Common/Models/AnalyticsModels/MetricItemAggMV1mByHostV2";
import MetricItemAggMV1mByK8sCluster from "Common/Models/AnalyticsModels/MetricItemAggMV1mByK8sCluster";
import MetricItemAggMV1mByService from "Common/Models/AnalyticsModels/MetricItemAggMV1mByService";
import { MigrationExecuteOptions } from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";
import logger from "Common/Server/Utils/Logger";
import ClickHouseMigrationUtil from "../../../FeatureSet/Workers/DataMigrations/ClickHouseMigrationUtil";
import DataMigrationBase from "../../../FeatureSet/Workers/DataMigrations/DataMigrationBase";
import { ModifyTtlWithoutRewriteOptions } from "../../../FeatureSet/Workers/DataMigrations/RoundTtlToDayOnMixedRetentionTables";
import { UNPINNED_DAY_PARTITION_MODELS } from "../../../FeatureSet/Workers/DataMigrations/UnpinDayPartitionsFromLongestRetention";
import UnpinMonthPartitionsFromLongestRetention, {
  UNPINNED_MONTH_PARTITION_MODELS,
} from "../../../FeatureSet/Workers/DataMigrations/UnpinMonthPartitionsFromLongestRetention";

type MockFunction = ReturnType<typeof jest.fn>;
type MockSpy = ReturnType<typeof jest.spyOn>;

const metricService: { execute: MockFunction } = MetricService as unknown as {
  execute: MockFunction;
};

const migrationUtil: { tableExists: MockFunction } =
  ClickHouseMigrationUtil as unknown as { tableExists: MockFunction };

const CLUSTER_ENV_KEY: string = "CLICKHOUSE_CLUSTER_NAME";

const MIGRATION_NAME: string = "UnpinMonthPartitionsFromLongestRetention";

// The TTL, written out: a change to RetentionTtl has to come through here.
const DAY_TTL: string = "toStartOfDay(retentionDate) + INTERVAL 1 DAY DELETE";

type ModelType = { new (): AnalyticsBaseModel };

interface Table {
  tableName: string;
  modelType: ModelType;
  partitionKey: string;
}

const TABLES: Array<Table> = [
  {
    tableName: "AuditLogV2",
    modelType: AuditLog,
    partitionKey: "toYYYYMM(createdAt)",
  },
  {
    tableName: "MetricItemAggMV1mByService",
    modelType: MetricItemAggMV1mByService,
    partitionKey: "toYYYYMM(bucketTime)",
  },
  {
    tableName: "MetricItemAggMV1mByHostV2",
    modelType: MetricItemAggMV1mByHostV2,
    partitionKey: "toYYYYMM(bucketTime)",
  },
  {
    tableName: "MetricItemAggMV1mByK8sCluster",
    modelType: MetricItemAggMV1mByK8sCluster,
    partitionKey: "toYYYYMM(bucketTime)",
  },
  {
    tableName: "MetricItemAggMV1mByContainer",
    modelType: MetricItemAggMV1mByContainer,
    partitionKey: "toYYYYMM(bucketTime)",
  },
];

function ttlStatement(table: Table, cluster: string = "oneuptime"): string {
  return `ALTER TABLE ${table.tableName}Local ON CLUSTER '${cluster}' MODIFY TTL ${DAY_TTL}`;
}

function settingStatement(table: Table, cluster: string = "oneuptime"): string {
  return `ALTER TABLE ${table.tableName}Local ON CLUSTER '${cluster}' MODIFY SETTING ttl_only_drop_parts = 0`;
}

function statementsFor(
  tables: Array<Table>,
  cluster: string = "oneuptime",
): Array<string> {
  return tables.flatMap((table: Table): Array<string> => {
    return [ttlStatement(table, cluster), settingStatement(table, cluster)];
  });
}

const EXPECTED_STATEMENTS: Array<string> = statementsFor(TABLES);

function tableNamed(tableName: string): Table {
  return TABLES.find((table: Table): boolean => {
    return table.tableName === tableName;
  })!;
}

function changedMessage(table: Table): string {
  return `${MIGRATION_NAME}: ${table.tableName}Local now expires rows a day at a time, no longer with the longest-lived row of their month`;
}

let savedClusterName: string | undefined;
let missingTables: Set<string>;
let tablesWhoseExistenceCheckFails: Map<string, unknown>;
// Keyed by "<local table> TTL" or "<local table> SETTING".
let statementsThatFail: Map<string, unknown>;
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

// What an ALTER statement modifies: TTL or SETTING.
function kindOf(statement: string): string {
  return statement.includes(" MODIFY TTL ") ? "TTL" : "SETTING";
}

function loggedMessages(spy: MockSpy): Array<string> {
  return spy.mock.calls.map((call: Array<unknown>): string => {
    return typeof call[0] === "string" ? call[0] : String(call[0]);
  });
}

async function migrationError(): Promise<Error> {
  try {
    await new UnpinMonthPartitionsFromLongestRetention().migrate();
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
  statementsThatFail = new Map<string, unknown>();
  events = [];

  metricService.execute.mockReset();
  metricService.execute.mockImplementation(
    async (statement: unknown): Promise<void> => {
      const key: string = `${tableOf(statement as string)} ${kindOf(statement as string)}`;
      events.push(`alter ${key}`);

      if (statementsThatFail.has(key)) {
        throw statementsThatFail.get(key);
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

describe("UnpinMonthPartitionsFromLongestRetention", () => {
  describe("what it is", () => {
    test("is a data migration recorded under its own name", () => {
      const migration: UnpinMonthPartitionsFromLongestRetention =
        new UnpinMonthPartitionsFromLongestRetention();

      expect(migration).toBeInstanceOf(DataMigrationBase);

      // The runner records it by this name: renaming it would run it again.
      expect(migration.name).toBe(MIGRATION_NAME);
    });

    test("runs on the clustered schema instead of being baselined", () => {
      /*
       * The analytics schema is always a cluster, and the runner records a
       * migration that opts out as executed without running it - which
       * would leave every existing install pinned for good.
       */
      expect(
        new UnpinMonthPartitionsFromLongestRetention().runsInClusterMode(),
      ).toBe(true);
    });

    test("changes exactly the audit log and the four per-entity metric rollups", () => {
      expect(
        UNPINNED_MONTH_PARTITION_MODELS.map((modelType: ModelType): string => {
          return new modelType().tableName;
        }),
      ).toEqual(
        TABLES.map((table: Table): string => {
          return table.tableName;
        }),
      );
    });

    test("shares no table with the migration that did the day-partitioned tables", () => {
      const dayTables: Array<string> = UNPINNED_DAY_PARTITION_MODELS.map(
        (modelType: ModelType): string => {
          return new modelType().tableName;
        },
      );

      for (const { tableName } of TABLES) {
        expect(dayTables).not.toContain(tableName);
      }
    });

    test.each(TABLES)(
      "gives $tableName the TTL its model declares, and its model no longer drops only whole parts - so a repaired install ends up like a fresh one",
      ({ tableName, modelType }: Table) => {
        const model: AnalyticsBaseModel = new modelType();

        expect(model.tableName).toBe(tableName);
        expect(model.ttlExpression).toBe(DAY_TTL);
        expect(model.tableSettings).not.toContain("ttl_only_drop_parts");
        // The other setting it had stays.
        expect(model.tableSettings).toBe(
          "non_replicated_deduplication_window = 10000",
        );
        expect(UNPINNED_MONTH_PARTITION_MODELS).toContain(modelType);
      },
    );

    test.each(TABLES)(
      "$tableName still partitions by month, and stamps a retentionDate per row",
      ({ modelType, partitionKey }: Table) => {
        const model: AnalyticsBaseModel = new modelType();

        expect(model.partitionKey).toBe(partitionKey);
        expect(model.getTableColumn("retentionDate")).toBeTruthy();
      },
    );

    test("each rollup keeps the latest retentionDate of the rows it merges, so its rounded TTL never deletes a row a read can still return", () => {
      for (const { modelType } of TABLES.slice(1)) {
        expect(
          new modelType().getTableColumn("retentionDate")
            ?.simpleAggregateFunction,
        ).toBe("max");
      }
    });
  });

  describe("the statements", () => {
    test("modify the TTL, then the setting, of each local storage table, ON CLUSTER", async () => {
      await new UnpinMonthPartitionsFromLongestRetention().migrate();

      expect(executedStatements()).toEqual(EXPECTED_STATEMENTS);
    });

    test("are what getTtlStatement and getSettingStatement render for each model", async () => {
      await new UnpinMonthPartitionsFromLongestRetention().migrate();

      expect(executedStatements()).toEqual(
        UNPINNED_MONTH_PARTITION_MODELS.flatMap(
          (modelType: ModelType): Array<string> => {
            const model: AnalyticsBaseModel = new modelType();

            return [
              UnpinMonthPartitionsFromLongestRetention.getTtlStatement(model),
              UnpinMonthPartitionsFromLongestRetention.getSettingStatement(
                model,
              ),
            ];
          },
        ),
      );
    });

    test("never alter the Distributed table the app writes through", async () => {
      await new UnpinMonthPartitionsFromLongestRetention().migrate();

      for (const statement of executedStatements()) {
        expect(tableOf(statement)).toMatch(/Local$/);

        for (const { tableName } of TABLES) {
          expect(statement).not.toContain(`ALTER TABLE ${tableName} `);
        }
      }
    });

    test("change the TTL and that one setting and nothing else: no MATERIALIZE, no DELETE WHERE, no partition key, no other setting", async () => {
      await new UnpinMonthPartitionsFromLongestRetention().migrate();

      const statements: Array<string> = executedStatements();

      for (const statement of statements.filter((s: string): boolean => {
        return kindOf(s) === "TTL";
      })) {
        expect(statement).toMatch(
          /^ALTER TABLE \w+ ON CLUSTER '[^']+' MODIFY TTL toStartOfDay\(retentionDate\) \+ INTERVAL 1 DAY DELETE$/,
        );
        expect(statement).not.toMatch(
          /MATERIALIZE|REMOVE TTL|MODIFY SETTING|SETTINGS|DROP|DELETE WHERE|PARTITION/,
        );
      }

      for (const statement of statements.filter((s: string): boolean => {
        return kindOf(s) === "SETTING";
      })) {
        expect(statement).toMatch(
          /^ALTER TABLE \w+ ON CLUSTER '[^']+' MODIFY SETTING ttl_only_drop_parts = 0$/,
        );
      }

      expect(statements).toHaveLength(TABLES.length * 2);
    });

    test("send the TTL without materializing it, which would rewrite every part of each table now", async () => {
      await new UnpinMonthPartitionsFromLongestRetention().migrate();

      for (const call of metricService.execute.mock.calls) {
        const statement: string = call[0] as string;

        if (kindOf(statement) === "TTL") {
          expect(call[1]).toBe(ModifyTtlWithoutRewriteOptions);
        } else {
          expect(call[1]).toBe(MigrationExecuteOptions);
        }
      }

      expect(
        ModifyTtlWithoutRewriteOptions.clickhouseSettings?.[
          "materialize_ttl_after_modify"
        ],
      ).toBe(0);
    });

    test("go through the migration connection, which waits out a slow cluster instead of failing", async () => {
      await new UnpinMonthPartitionsFromLongestRetention().migrate();

      expect(metricService.execute).toHaveBeenCalledTimes(TABLES.length * 2);

      for (const options of [
        ModifyTtlWithoutRewriteOptions,
        MigrationExecuteOptions,
      ]) {
        expect(options.useMigrationConnection).toBe(true);
        expect(
          options.clickhouseSettings?.["distributed_ddl_output_mode"],
        ).toBe("null_status_on_timeout");
      }
    });

    test("follow CLICKHOUSE_CLUSTER_NAME", async () => {
      process.env[CLUSTER_ENV_KEY] = "telemetry_cluster";

      await new UnpinMonthPartitionsFromLongestRetention().migrate();

      expect(executedStatements()).toEqual(
        statementsFor(TABLES, "telemetry_cluster"),
      );
    });

    test("log each table it changed", async () => {
      await new UnpinMonthPartitionsFromLongestRetention().migrate();

      expect(loggedMessages(infoSpy)).toEqual(TABLES.map(changedMessage));
      expect(errorSpy).not.toHaveBeenCalled();
    });
  });

  describe("which tables it touches", () => {
    test("checks that each local table exists right before altering it", async () => {
      await new UnpinMonthPartitionsFromLongestRetention().migrate();

      expect(events).toEqual(
        TABLES.flatMap((table: Table): Array<string> => {
          return [
            `exists ${table.tableName}Local`,
            `alter ${table.tableName}Local TTL`,
            `alter ${table.tableName}Local SETTING`,
          ];
        }),
      );
    });

    test("skips a table that does not exist, and still changes the others", async () => {
      missingTables.add("MetricItemAggMV1mByK8sClusterLocal");

      await new UnpinMonthPartitionsFromLongestRetention().migrate();

      expect(executedStatements()).toEqual(
        statementsFor(
          TABLES.filter((table: Table): boolean => {
            return table.tableName !== "MetricItemAggMV1mByK8sCluster";
          }),
        ),
      );
      expect(loggedMessages(infoSpy)).toContain(
        `${MIGRATION_NAME}: MetricItemAggMV1mByK8sClusterLocal does not exist; nothing to change.`,
      );
      expect(errorSpy).not.toHaveBeenCalled();
    });

    test("does nothing, and succeeds, where none of them exist yet", async () => {
      for (const { tableName } of TABLES) {
        missingTables.add(`${tableName}Local`);
      }

      await expect(
        new UnpinMonthPartitionsFromLongestRetention().migrate(),
      ).resolves.toBeUndefined();

      expect(metricService.execute).not.toHaveBeenCalled();
      expect(migrationUtil.tableExists).toHaveBeenCalledTimes(TABLES.length);
    });

    test("never asks about, or alters, the tables it leaves alone", async () => {
      await new UnpinMonthPartitionsFromLongestRetention().migrate();

      const touched: Array<string> = [
        ...migrationUtil.tableExists.mock.calls.map(
          (call: Array<unknown>): string => {
            return call[0] as string;
          },
        ),
        ...executedStatements().map(tableOf),
      ];

      for (const table of [
        // Done by the migrations before it.
        "LogItemV3Local",
        "MetricItemV3Local",
        "MetricItemAggMV1mLocal",
        "SpanItemV3Local",
        "ExceptionItemV3Local",
        // One install-wide retention: a day expires as one.
        "MonitorLogV3Local",
        "MetricBaselineHourlyLocal",
        // Partitioned by when their rows expire.
        "MutableMetricItemLocal",
        "ThreatIntelIndicatorItemV1Local",
      ]) {
        expect(touched).not.toContain(table);
      }
    });
  });

  describe("when a table cannot be changed", () => {
    test("keeps going, then fails naming the table and why", async () => {
      statementsThatFail.set(
        "MetricItemAggMV1mByServiceLocal SETTING",
        new Error("Code: 497. Not enough privileges"),
      );

      const error: Error = await migrationError();

      // Every table was still tried, the ones after the failed one included.
      expect(executedStatements()).toEqual(EXPECTED_STATEMENTS);

      expect(error.message).toBe(
        `${MIGRATION_NAME}: could not change MetricItemAggMV1mByServiceLocal: Code: 497. Not enough privileges`,
      );
    });

    test("leaves the setting alone on a table whose TTL it could not change", async () => {
      /*
       * Cleared on the old `retentionDate DELETE`, the table would expire
       * rows one at a time and rewrite its month every
       * merge_with_ttl_timeout while they expire. Left set, it drops whole
       * parts as it did, until the retry.
       */
      statementsThatFail.set(
        "AuditLogV2Local TTL",
        new Error("Timeout error."),
      );

      const error: Error = await migrationError();

      expect(executedStatements()).not.toContain(
        settingStatement(tableNamed("AuditLogV2")),
      );
      expect(executedStatements()).toEqual([
        ttlStatement(tableNamed("AuditLogV2")),
        ...statementsFor(TABLES.slice(1)),
      ]);
      expect(error.message).toBe(
        `${MIGRATION_NAME}: could not change AuditLogV2Local: Timeout error.`,
      );
    });

    test("names every table that failed", async () => {
      statementsThatFail.set("AuditLogV2Local TTL", new Error("first"));
      statementsThatFail.set(
        "MetricItemAggMV1mByContainerLocal SETTING",
        new Error("second"),
      );

      const error: Error = await migrationError();

      expect(error.message).toBe(
        `${MIGRATION_NAME}: could not change AuditLogV2Local: first; MetricItemAggMV1mByContainerLocal: second`,
      );
    });

    test("treats a failed existence check as a failure, not as a missing table", async () => {
      tablesWhoseExistenceCheckFails.set(
        "MetricItemAggMV1mByHostV2Local",
        new Error("Timeout error."),
      );

      const error: Error = await migrationError();

      expect(executedStatements()).toEqual(
        statementsFor(
          TABLES.filter((table: Table): boolean => {
            return table.tableName !== "MetricItemAggMV1mByHostV2";
          }),
        ),
      );
      expect(error.message).toBe(
        `${MIGRATION_NAME}: could not change MetricItemAggMV1mByHostV2Local: Timeout error.`,
      );
    });

    test("reports a rejection that is not an Error", async () => {
      statementsThatFail.set("AuditLogV2Local TTL", "socket hang up");

      const error: Error = await migrationError();

      expect(error).toBeInstanceOf(Error);
      expect(error.message).toBe(
        `${MIGRATION_NAME}: could not change AuditLogV2Local: socket hang up`,
      );
    });

    test("logs the failure, and does not claim to have changed that table", async () => {
      const cause: Error = new Error("boom");
      statementsThatFail.set("AuditLogV2Local TTL", cause);

      await migrationError();

      expect(loggedMessages(errorSpy)).toContain(
        `${MIGRATION_NAME}: failed on AuditLogV2Local:`,
      );
      expect(errorSpy).toHaveBeenCalledWith(cause);
      expect(loggedMessages(infoSpy)).not.toContain(
        changedMessage(tableNamed("AuditLogV2")),
      );
    });
  });

  describe("running again, and rolling back", () => {
    test("is idempotent: a second run issues the same statements again", async () => {
      await new UnpinMonthPartitionsFromLongestRetention().migrate();
      await new UnpinMonthPartitionsFromLongestRetention().migrate();

      expect(executedStatements()).toEqual([
        ...EXPECTED_STATEMENTS,
        ...EXPECTED_STATEMENTS,
      ]);
    });

    test("a run that failed succeeds when retried", async () => {
      statementsThatFail.set(
        "AuditLogV2Local TTL",
        new Error("Timeout error."),
      );

      await migrationError();

      statementsThatFail.clear();
      metricService.execute.mockClear();

      await expect(
        new UnpinMonthPartitionsFromLongestRetention().migrate(),
      ).resolves.toBeUndefined();
      expect(executedStatements()).toEqual(EXPECTED_STATEMENTS);
    });

    test("rollback puts nothing back", async () => {
      await expect(
        new UnpinMonthPartitionsFromLongestRetention().rollback(),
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

    test("runs after the migrations that create the rollups and that did the same for the other tables, and before the two slots kept last", () => {
      const position: number = registered.indexOf(MIGRATION_NAME);

      for (const earlier of [
        "AddMetricEntityMinuteAggregateMaterializedViews",
        "DropTtlOnlyDropPartsFromMixedRetentionTables",
        "RoundTtlToDayOnMixedRetentionTables",
        "UnpinDayPartitionsFromLongestRetention",
      ]) {
        expect(registered.indexOf(earlier)).toBeGreaterThan(-1);
        expect(position).toBeGreaterThan(registered.indexOf(earlier));
      }

      expect(position).toBeLessThan(
        registered.indexOf("BackfillIncidentCallTranscriptSignInAccount"),
      );
      expect(position).toBeLessThan(
        registered.indexOf("AddAuditLogMcpClientColumns"),
      );
    });
  });
});
