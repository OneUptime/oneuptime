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
 * 4e6e3e60e6a (#11743) widened the minute histogram projections of logs and
 * spans under new names - proj_severity_histogram_v2, proj_hist_by_minute_v2
 * - and boot schema-sync, which only adds, put them beside the old ones on
 * every existing table. So an install created before it builds both
 * histograms on every insert into, and every merge of, its two largest
 * tables, where a fresh install builds one (#12223). This migration drops
 * the old ones.
 *
 * What is pinned:
 *
 *   - which projections it drops, that the models no longer declare them
 *     and do declare what replaced them;
 *   - the statements: the local storage table, ON CLUSTER, DROP PROJECTION
 *     IF EXISTS and nothing else, through the migration connection, and
 *     without waiting for the mutation that takes the files out of each
 *     part (alter_sync = 0), which would hold each host's DDL queue;
 *   - a table that does not exist, or no longer has the old projection, is
 *     left alone - DROP PROJECTION IF EXISTS of one that is not there still
 *     queues a mutation over every part - and a table without the
 *     replacement keeps the old one, as its histograms read it;
 *   - every table is tried even after one fails, and then the migration
 *     fails naming each; a second run drops only what is left, its rollback
 *     does nothing, it runs on the clustered schema, and its place in the
 *     chain;
 *   - ClickHouseMigrationUtil.getProjectionNames, which it reads them with.
 *
 * DropReplacedHistogramProjectionsClickhouse.test.ts runs it against a real
 * ClickHouse server.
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
      default: { tableExists: jest.fn(), getProjectionNames: jest.fn() },
    };
  },
);

import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Log from "Common/Models/AnalyticsModels/Log";
import Span from "Common/Models/AnalyticsModels/Span";
import { MigrationExecuteOptions } from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";
import logger from "Common/Server/Utils/Logger";
import Projection from "Common/Types/AnalyticsDatabase/Projection";
import ClickHouseMigrationUtil from "../../../FeatureSet/Workers/DataMigrations/ClickHouseMigrationUtil";
import DataMigrationBase from "../../../FeatureSet/Workers/DataMigrations/DataMigrationBase";
import DropReplacedHistogramProjections, {
  DropProjectionWithoutWaitingOptions,
  REPLACED_HISTOGRAM_PROJECTIONS,
  ReplacedProjection,
} from "../../../FeatureSet/Workers/DataMigrations/DropReplacedHistogramProjections";

type MockFunction = ReturnType<typeof jest.fn>;
type MockSpy = ReturnType<typeof jest.spyOn>;

const metricService: { execute: MockFunction; executeQuery: MockFunction } =
  MetricService as unknown as {
    execute: MockFunction;
    executeQuery: MockFunction;
  };

const migrationUtil: {
  tableExists: MockFunction;
  getProjectionNames: MockFunction;
} = ClickHouseMigrationUtil as unknown as {
  tableExists: MockFunction;
  getProjectionNames: MockFunction;
};

const CLUSTER_ENV_KEY: string = "CLICKHOUSE_CLUSTER_NAME";

const MIGRATION_NAME: string = "DropReplacedHistogramProjections";

type ModelType = { new (): AnalyticsBaseModel };

interface Table {
  tableName: string;
  modelType: ModelType;
  // Its minute histogram, as an install created before 4e6e3e60e6a has it.
  old: string;
  // What the model declares instead.
  replacement: string;
}

const LOGS: Table = {
  tableName: "LogItemV3",
  modelType: Log,
  old: "proj_severity_histogram",
  replacement: "proj_severity_histogram_v2",
};

const SPANS: Table = {
  tableName: "SpanItemV3",
  modelType: Span,
  old: "proj_hist_by_minute",
  replacement: "proj_hist_by_minute_v2",
};

const TABLES: Array<Table> = [LOGS, SPANS];

// The projections each local table has on an install created before it.
const UPGRADED_PROJECTIONS: Record<string, Array<string>> = {
  LogItemV3Local: ["proj_severity_histogram", "proj_severity_histogram_v2"],
  SpanItemV3Local: [
    "proj_agg_by_service",
    "proj_hist_by_minute",
    "proj_hist_by_minute_v2",
    "proj_trace_by_id",
  ],
};

function dropStatement(table: Table, cluster: string = "oneuptime"): string {
  return `ALTER TABLE ${table.tableName}Local ON CLUSTER '${cluster}' DROP PROJECTION IF EXISTS ${table.old}`;
}

let savedClusterName: string | undefined;
let missingTables: Set<string>;
// What getProjectionNames answers for each local table.
let projectionsOf: Record<string, Array<string>>;
let failingReads: Map<string, unknown>;
let failingDrops: Map<string, unknown>;
let events: Array<string>;
let infoSpy: MockSpy;
let warnSpy: MockSpy;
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

function projectionNames(modelType: ModelType): Array<string> {
  return new modelType().projections.map((projection: Projection): string => {
    return projection.name;
  });
}

async function migrationError(): Promise<Error> {
  try {
    await new DropReplacedHistogramProjections().migrate();
  } catch (err) {
    return err as Error;
  }

  throw new Error("expected the migration to fail");
}

beforeEach(() => {
  savedClusterName = process.env[CLUSTER_ENV_KEY];
  delete process.env[CLUSTER_ENV_KEY];

  missingTables = new Set<string>();
  projectionsOf = {
    LogItemV3Local: [...UPGRADED_PROJECTIONS["LogItemV3Local"]!],
    SpanItemV3Local: [...UPGRADED_PROJECTIONS["SpanItemV3Local"]!],
  };
  failingReads = new Map<string, unknown>();
  failingDrops = new Map<string, unknown>();
  events = [];

  metricService.execute.mockReset();
  metricService.execute.mockImplementation(
    async (statement: unknown): Promise<void> => {
      const table: string = tableOf(statement as string);
      events.push(`drop ${table}`);

      if (failingDrops.has(table)) {
        throw failingDrops.get(table);
      }

      // What the server does: the projection is gone from the table.
      const dropped: string = (statement as string).split(" ").pop()!;
      projectionsOf[table] = (projectionsOf[table] || []).filter(
        (name: string): boolean => {
          return name !== dropped;
        },
      );
    },
  );
  metricService.executeQuery.mockReset();

  migrationUtil.tableExists.mockReset();
  migrationUtil.tableExists.mockImplementation(
    async (table: unknown): Promise<boolean> => {
      events.push(`exists ${table as string}`);

      return !missingTables.has(table as string);
    },
  );

  migrationUtil.getProjectionNames.mockReset();
  migrationUtil.getProjectionNames.mockImplementation(
    async (table: unknown): Promise<Array<string>> => {
      events.push(`projections ${table as string}`);

      if (failingReads.has(table as string)) {
        throw failingReads.get(table as string);
      }

      return [...(projectionsOf[table as string] || [])];
    },
  );

  infoSpy = jest.spyOn(logger, "info").mockImplementation(() => {
    return undefined;
  });
  warnSpy = jest.spyOn(logger, "warn").mockImplementation(() => {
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
  warnSpy.mockRestore();
  errorSpy.mockRestore();
});

describe("DropReplacedHistogramProjections", () => {
  describe("what it is", () => {
    test("is a data migration recorded under its own name", () => {
      const migration: DropReplacedHistogramProjections =
        new DropReplacedHistogramProjections();

      expect(migration).toBeInstanceOf(DataMigrationBase);

      // The runner records it by this name: renaming it would run it again.
      expect(migration.name).toBe(MIGRATION_NAME);
    });

    test("runs on the clustered schema instead of being baselined", () => {
      /*
       * The analytics schema is always a cluster, and the runner records a
       * migration that opts out as executed without running it - which
       * would leave every existing install building both histograms.
       */
      expect(new DropReplacedHistogramProjections().runsInClusterMode()).toBe(
        true,
      );
    });

    test("drops exactly the old log and span minute histograms", () => {
      expect(
        REPLACED_HISTOGRAM_PROJECTIONS.map(
          (replaced: ReplacedProjection): Array<string> => {
            return [
              new replaced.modelType().tableName,
              replaced.name,
              replaced.replacedBy,
            ];
          },
        ),
      ).toEqual(
        TABLES.map((table: Table): Array<string> => {
          return [table.tableName, table.old, table.replacement];
        }),
      );
    });

    test.each(TABLES)(
      "$tableName: its model no longer declares $old, and declares $replacement - so a repaired install ends up like a fresh one",
      ({ tableName, modelType, old, replacement }: Table) => {
        expect(new modelType().tableName).toBe(tableName);
        expect(projectionNames(modelType)).not.toContain(old);
        expect(projectionNames(modelType)).toContain(replacement);
      },
    );

    test("the log replacement groups by everything the old one did, and the service; the span one, by everything and whether a span is an entry span and has an exception - so every read of the old one can read it", () => {
      const groupBy: (query: string) => Array<string> = (
        query: string,
      ): Array<string> => {
        return query
          .split(" GROUP BY ")[1]!
          .split(",")
          .map((key: string): string => {
            return key.trim();
          });
      };
      const queryOf: (modelType: ModelType, name: string) => string = (
        modelType: ModelType,
        name: string,
      ): string => {
        return new modelType().projections.find(
          (projection: Projection): boolean => {
            return projection.name === name;
          },
        )!.query;
      };

      // The old ones, as 4e6e3e60e6a's parent declared them.
      const oldLogKeys: Array<string> = ["projectId", "severityText", "minute"];
      const oldSpanKeys: Array<string> = [
        "projectId",
        "minute",
        "primaryEntityId",
        "statusCode",
        "isRootSpan",
      ];

      expect(groupBy(queryOf(Log, LOGS.replacement))).toEqual(
        expect.arrayContaining([...oldLogKeys, "primaryEntityId"]),
      );
      expect(groupBy(queryOf(Span, SPANS.replacement))).toEqual(
        expect.arrayContaining([...oldSpanKeys, "isEntrySpan", "hasException"]),
      );
      // ...over the same minutes.
      expect(queryOf(Log, LOGS.replacement)).toContain(
        "toStartOfInterval(time, INTERVAL 1 MINUTE) AS minute",
      );
      expect(queryOf(Span, SPANS.replacement)).toContain(
        "toStartOfMinute(startTime) AS minute",
      );
    });
  });

  describe("the statements", () => {
    test("drop the old projection from each local storage table, ON CLUSTER", async () => {
      await new DropReplacedHistogramProjections().migrate();

      expect(executedStatements()).toEqual([
        dropStatement(LOGS),
        dropStatement(SPANS),
      ]);
    });

    test("are what getStatement renders for each", async () => {
      await new DropReplacedHistogramProjections().migrate();

      expect(executedStatements()).toEqual(
        REPLACED_HISTOGRAM_PROJECTIONS.map(
          (replaced: ReplacedProjection): string => {
            return DropReplacedHistogramProjections.getStatement(replaced);
          },
        ),
      );
    });

    test("follow CLICKHOUSE_CLUSTER_NAME", async () => {
      process.env[CLUSTER_ENV_KEY] = "analytics-prod";

      await new DropReplacedHistogramProjections().migrate();

      expect(executedStatements()).toEqual([
        dropStatement(LOGS, "analytics-prod"),
        dropStatement(SPANS, "analytics-prod"),
      ]);
    });

    test("drop that one projection and nothing else, and never from the Distributed table the app writes through", async () => {
      await new DropReplacedHistogramProjections().migrate();

      for (const statement of executedStatements()) {
        expect(statement).toMatch(
          /^ALTER TABLE \w+Local ON CLUSTER '[^']+' DROP PROJECTION IF EXISTS (proj_severity_histogram|proj_hist_by_minute)$/,
        );
        expect(statement).not.toMatch(
          /_v2|MATERIALIZE|CLEAR|DELETE|COLUMN|INDEX|SETTING|TTL/,
        );
      }
    });

    test("go through the migration connection and return without waiting for the mutation that takes the files out of each part", async () => {
      await new DropReplacedHistogramProjections().migrate();

      for (const call of metricService.execute.mock.calls) {
        expect(call[1]).toBe(DropProjectionWithoutWaitingOptions);
      }

      expect(DropProjectionWithoutWaitingOptions).toEqual({
        ...MigrationExecuteOptions,
        clickhouseSettings: {
          ...MigrationExecuteOptions.clickhouseSettings,
          alter_sync: "0",
        },
      });
      expect(DropProjectionWithoutWaitingOptions.useMigrationConnection).toBe(
        true,
      );
      // A slow cluster is waited out, then left to finish, not a failure.
      expect(
        DropProjectionWithoutWaitingOptions.clickhouseSettings?.[
          "distributed_ddl_output_mode"
        ],
      ).toBe("null_status_on_timeout");
      // The migration connection's own options are left as they are.
      expect(MigrationExecuteOptions.clickhouseSettings).not.toHaveProperty(
        "alter_sync",
      );
    });

    test("log each projection it dropped", async () => {
      await new DropReplacedHistogramProjections().migrate();

      expect(loggedMessages(infoSpy)).toEqual([
        "DropReplacedHistogramProjections: dropped proj_severity_histogram from LogItemV3Local; proj_severity_histogram_v2 answers its reads, and ClickHouse takes its files out of each part in the background",
        "DropReplacedHistogramProjections: dropped proj_hist_by_minute from SpanItemV3Local; proj_hist_by_minute_v2 answers its reads, and ClickHouse takes its files out of each part in the background",
      ]);
    });
  });

  describe("which tables it touches", () => {
    test("checks that each table exists, then reads its projections, right before dropping from it", async () => {
      await new DropReplacedHistogramProjections().migrate();

      expect(events).toEqual([
        "exists LogItemV3Local",
        "projections LogItemV3Local",
        "drop LogItemV3Local",
        "exists SpanItemV3Local",
        "projections SpanItemV3Local",
        "drop SpanItemV3Local",
      ]);
    });

    test("skips a table that does not exist, and still drops from the other", async () => {
      missingTables.add("LogItemV3Local");

      await new DropReplacedHistogramProjections().migrate();

      expect(executedStatements()).toEqual([dropStatement(SPANS)]);
      expect(events).not.toContain("projections LogItemV3Local");
      expect(loggedMessages(infoSpy)).toContain(
        "DropReplacedHistogramProjections: LogItemV3Local does not exist; nothing to drop.",
      );
    });

    test("leaves a fresh install alone: no statement where the old projection is not there, as even IF EXISTS would queue a mutation over every part", async () => {
      projectionsOf = {
        LogItemV3Local: ["proj_severity_histogram_v2"],
        SpanItemV3Local: projectionNames(Span),
      };

      await new DropReplacedHistogramProjections().migrate();

      expect(executedStatements()).toEqual([]);
      expect(loggedMessages(infoSpy)).toEqual([
        "DropReplacedHistogramProjections: LogItemV3Local has no proj_severity_histogram; nothing to drop.",
        "DropReplacedHistogramProjections: SpanItemV3Local has no proj_hist_by_minute; nothing to drop.",
      ]);
    });

    test("keeps the old projection on a table that lacks its replacement - its histograms still read it - and says so, without failing", async () => {
      projectionsOf["LogItemV3Local"] = ["proj_severity_histogram"];

      await new DropReplacedHistogramProjections().migrate();

      expect(executedStatements()).toEqual([dropStatement(SPANS)]);
      expect(loggedMessages(warnSpy)).toEqual([
        "DropReplacedHistogramProjections: LogItemV3Local has no proj_severity_histogram_v2, so proj_severity_histogram is kept: its histograms still read it.",
      ]);
    });

    test("never reads or alters any other table", async () => {
      await new DropReplacedHistogramProjections().migrate();

      const touched: Set<string> = new Set<string>(
        events.map((event: string): string => {
          return event.split(" ")[1]!;
        }),
      );

      expect(Array.from(touched)).toEqual([
        "LogItemV3Local",
        "SpanItemV3Local",
      ]);
    });
  });

  describe("when a table cannot be changed", () => {
    test("keeps going, then fails naming the table and why", async () => {
      failingDrops.set(
        "LogItemV3Local",
        new Error("Code: 999. Coordination error"),
      );

      const error: Error = await migrationError();

      expect(executedStatements()).toEqual([
        dropStatement(LOGS),
        dropStatement(SPANS),
      ]);
      expect(error.message).toBe(
        "DropReplacedHistogramProjections: could not drop from LogItemV3Local: Code: 999. Coordination error",
      );
    });

    test("names every table that failed", async () => {
      failingDrops.set("LogItemV3Local", new Error("first"));
      failingReads.set("SpanItemV3Local", new Error("second"));

      const error: Error = await migrationError();

      expect(error.message).toBe(
        "DropReplacedHistogramProjections: could not drop from LogItemV3Local: first; SpanItemV3Local: second",
      );
    });

    test("treats a failed read of the projections as a failure, not as a table without the old one", async () => {
      failingReads.set("SpanItemV3Local", new Error("Code: 159. Timeout"));

      const error: Error = await migrationError();

      expect(executedStatements()).toEqual([dropStatement(LOGS)]);
      expect(error.message).toContain("SpanItemV3Local: Code: 159. Timeout");
    });

    test("reports a rejection that is not an Error", async () => {
      failingDrops.set("SpanItemV3Local", "socket hang up");

      const error: Error = await migrationError();

      expect(error.message).toBe(
        "DropReplacedHistogramProjections: could not drop from SpanItemV3Local: socket hang up",
      );
    });

    test("logs the failure, and does not claim to have dropped from that table", async () => {
      failingDrops.set("LogItemV3Local", new Error("boom"));

      await migrationError();

      expect(loggedMessages(errorSpy)).toContain(
        "DropReplacedHistogramProjections: failed on LogItemV3Local:",
      );
      expect(
        loggedMessages(infoSpy).filter((message: string): boolean => {
          return message.includes("from LogItemV3Local");
        }),
      ).toEqual([]);
    });
  });

  describe("running again, and rolling back", () => {
    test("a second run finds nothing left to drop, and issues nothing", async () => {
      await new DropReplacedHistogramProjections().migrate();
      metricService.execute.mockClear();

      await new DropReplacedHistogramProjections().migrate();

      expect(executedStatements()).toEqual([]);
      expect(projectionsOf).toEqual({
        LogItemV3Local: ["proj_severity_histogram_v2"],
        SpanItemV3Local: [
          "proj_agg_by_service",
          "proj_hist_by_minute_v2",
          "proj_trace_by_id",
        ],
      });
    });

    test("a run that failed drops only what is left when retried", async () => {
      failingDrops.set("SpanItemV3Local", new Error("Keeper is down"));
      await migrationError();

      failingDrops.clear();
      metricService.execute.mockClear();

      await new DropReplacedHistogramProjections().migrate();

      expect(executedStatements()).toEqual([dropStatement(SPANS)]);
    });

    test("rollback puts nothing back", async () => {
      await new DropReplacedHistogramProjections().rollback();

      expect(metricService.execute).not.toHaveBeenCalled();
      expect(migrationUtil.getProjectionNames).not.toHaveBeenCalled();
    });
  });

  describe("ClickHouseMigrationUtil.getProjectionNames", () => {
    const actual: typeof ClickHouseMigrationUtil = (
      jest.requireActual(
        "../../../FeatureSet/Workers/DataMigrations/ClickHouseMigrationUtil",
      ) as { default: typeof ClickHouseMigrationUtil }
    ).default;

    // A server that has system.projections, as 24.10 and later have.
    function answerAsServerWithSystemProjections(
      projections: Array<string>,
    ): void {
      metricService.executeQuery.mockImplementation((async (query: string) => {
        return {
          json: async () => {
            return query.includes("name = 'projections'")
              ? { data: [{ found: "1" }] }
              : {
                  data: projections.map((name: string) => {
                    return { name };
                  }),
                };
          },
        };
      }) as never);
    }

    test("reads the table's projections from system.projections, through the migration connection, in order", async () => {
      answerAsServerWithSystemProjections([
        "proj_hist_by_minute",
        "proj_trace_by_id",
      ]);

      expect(await actual.getProjectionNames("SpanItemV3Local")).toEqual([
        "proj_hist_by_minute",
        "proj_trace_by_id",
      ]);
      expect(metricService.executeQuery.mock.calls).toEqual([
        [
          "SELECT count() AS found FROM system.tables WHERE database = 'system' AND name = 'projections'",
          MigrationExecuteOptions,
        ],
        [
          "SELECT name FROM system.projections WHERE database = currentDatabase() AND table = 'SpanItemV3Local' ORDER BY name",
          MigrationExecuteOptions,
        ],
      ]);
    });

    test("answers none for a table without projections, and quotes the name it is given", async () => {
      answerAsServerWithSystemProjections([]);

      expect(await actual.getProjectionNames("Odd'Table")).toEqual([]);
      expect(metricService.executeQuery.mock.calls[1]![0]).toContain(
        "table = 'Odd''Table'",
      );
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

    test("runs after the migration that created the V3 tables and the one that last altered them, and before the two slots kept last", () => {
      const position: number = registered.indexOf(MIGRATION_NAME);

      for (const earlier of [
        "MigrateTelemetryToV3PrimaryEntityId",
        "UnpinDayPartitionsFromLongestRetention",
        "UnpinMonthPartitionsFromLongestRetention",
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
