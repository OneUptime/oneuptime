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
 * proj_trace_by_id on SpanItemV3 and proj_exception_group on ExceptionItemV3
 * were built into every part of the two tables, and no read could use
 * either: every read of a trace reads more than the 10 span columns the
 * first held, and every read of exceptions asks for a window of time and
 * the retention filter, which the second had not got (#12231). This
 * migration drops them from the installs that still build them.
 *
 * What is pinned:
 *
 *   - which projections it drops, and that the models no longer declare
 *     them, so a repaired install ends up like a fresh one;
 *   - the statements: the local storage table, ON CLUSTER, DROP PROJECTION
 *     IF EXISTS and nothing else, through the migration connection, and
 *     without waiting for the mutation that takes the files out of each
 *     part (alter_sync = 0), which would hold each host's DDL queue;
 *   - a table that does not exist, or no longer has the projection, is
 *     left alone: DROP PROJECTION IF EXISTS of one that is not there still
 *     queues a mutation over every part;
 *   - every table is tried even after one fails, and then the migration
 *     fails naming each; a second run drops only what is left, its rollback
 *     does nothing, it runs on the clustered schema, and its place in the
 *     chain.
 *
 * DropTraceByIdAndExceptionGroupProjectionsClickhouse.test.ts runs it
 * against a real ClickHouse server, with the reads that might have used
 * the projections.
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
import ExceptionInstance from "Common/Models/AnalyticsModels/ExceptionInstance";
import Span from "Common/Models/AnalyticsModels/Span";
import MetricService from "Common/Server/Services/MetricService";
import logger from "Common/Server/Utils/Logger";
import Projection from "Common/Types/AnalyticsDatabase/Projection";
import ClickHouseMigrationUtil from "../../../FeatureSet/Workers/DataMigrations/ClickHouseMigrationUtil";
import DataMigrationBase from "../../../FeatureSet/Workers/DataMigrations/DataMigrationBase";
import { DropProjectionWithoutWaitingOptions } from "../../../FeatureSet/Workers/DataMigrations/DropReplacedHistogramProjections";
import DropTraceByIdAndExceptionGroupProjections, {
  UNREAD_PROJECTIONS,
  UnreadProjection,
} from "../../../FeatureSet/Workers/DataMigrations/DropTraceByIdAndExceptionGroupProjections";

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

const MIGRATION_NAME: string = "DropTraceByIdAndExceptionGroupProjections";

type ModelType = { new (): AnalyticsBaseModel };

interface Table {
  tableName: string;
  modelType: ModelType;
  // The projection no read uses, as an earlier release declared it.
  unread: string;
}

const SPANS: Table = {
  tableName: "SpanItemV3",
  modelType: Span,
  unread: "proj_trace_by_id",
};

const EXCEPTIONS: Table = {
  tableName: "ExceptionItemV3",
  modelType: ExceptionInstance,
  unread: "proj_exception_group",
};

const TABLES: Array<Table> = [SPANS, EXCEPTIONS];

// The projections each local table has on an install created before it.
const UPGRADED_PROJECTIONS: Record<string, Array<string>> = {
  SpanItemV3Local: [
    "proj_agg_by_service",
    "proj_hist_by_minute_v2",
    "proj_trace_by_id",
  ],
  ExceptionItemV3Local: ["proj_exception_group"],
};

function dropStatement(table: Table, cluster: string = "oneuptime"): string {
  return `ALTER TABLE ${table.tableName}Local ON CLUSTER '${cluster}' DROP PROJECTION IF EXISTS ${table.unread}`;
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
    await new DropTraceByIdAndExceptionGroupProjections().migrate();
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
    SpanItemV3Local: [...UPGRADED_PROJECTIONS["SpanItemV3Local"]!],
    ExceptionItemV3Local: [...UPGRADED_PROJECTIONS["ExceptionItemV3Local"]!],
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

describe("DropTraceByIdAndExceptionGroupProjections", () => {
  describe("what it is", () => {
    test("is a data migration recorded under its own name", () => {
      const migration: DropTraceByIdAndExceptionGroupProjections =
        new DropTraceByIdAndExceptionGroupProjections();

      expect(migration).toBeInstanceOf(DataMigrationBase);

      // The runner records it by this name: renaming it would run it again.
      expect(migration.name).toBe(MIGRATION_NAME);
    });

    test("runs on the clustered schema instead of being baselined", () => {
      /*
       * The analytics schema is always a cluster, and the runner records a
       * migration that opts out as executed without running it - which
       * would leave every existing install building both projections.
       */
      expect(
        new DropTraceByIdAndExceptionGroupProjections().runsInClusterMode(),
      ).toBe(true);
    });

    test("drops exactly the span table's proj_trace_by_id and the exception table's proj_exception_group", () => {
      expect(
        UNREAD_PROJECTIONS.map((unread: UnreadProjection): Array<string> => {
          return [new unread.modelType().tableName, unread.name];
        }),
      ).toEqual(
        TABLES.map((table: Table): Array<string> => {
          return [table.tableName, table.unread];
        }),
      );
    });

    test.each(TABLES)(
      "$tableName: its model no longer declares $unread, so a repaired install ends up like a fresh one",
      ({ tableName, modelType, unread }: Table) => {
        expect(new modelType().tableName).toBe(tableName);
        expect(projectionNames(modelType)).not.toContain(unread);
      },
    );

    test("the span model keeps the projections its reads use", () => {
      expect(projectionNames(Span)).toEqual([
        "proj_agg_by_service",
        "proj_hist_by_minute_v2",
      ]);
      expect(projectionNames(ExceptionInstance)).toEqual([]);
    });
  });

  describe("the statements", () => {
    test("drop the projection from each local storage table, ON CLUSTER", async () => {
      await new DropTraceByIdAndExceptionGroupProjections().migrate();

      expect(executedStatements()).toEqual([
        dropStatement(SPANS),
        dropStatement(EXCEPTIONS),
      ]);
    });

    test("are what getStatement renders for each", async () => {
      await new DropTraceByIdAndExceptionGroupProjections().migrate();

      expect(executedStatements()).toEqual(
        UNREAD_PROJECTIONS.map((unread: UnreadProjection): string => {
          return DropTraceByIdAndExceptionGroupProjections.getStatement(unread);
        }),
      );
    });

    test("follow CLICKHOUSE_CLUSTER_NAME", async () => {
      process.env[CLUSTER_ENV_KEY] = "analytics-prod";

      await new DropTraceByIdAndExceptionGroupProjections().migrate();

      expect(executedStatements()).toEqual([
        dropStatement(SPANS, "analytics-prod"),
        dropStatement(EXCEPTIONS, "analytics-prod"),
      ]);
    });

    test("drop that one projection and nothing else, and never from the Distributed table the app writes through", async () => {
      await new DropTraceByIdAndExceptionGroupProjections().migrate();

      for (const statement of executedStatements()) {
        expect(statement).toMatch(
          /^ALTER TABLE \w+Local ON CLUSTER '[^']+' DROP PROJECTION IF EXISTS (proj_trace_by_id|proj_exception_group)$/,
        );
        expect(statement).not.toMatch(
          /proj_agg_by_service|proj_hist|MATERIALIZE|CLEAR|DELETE|COLUMN|INDEX|SETTING|TTL/,
        );
      }
    });

    test("go through the migration connection and return without waiting for the mutation that takes the files out of each part", async () => {
      await new DropTraceByIdAndExceptionGroupProjections().migrate();

      expect(metricService.execute).toHaveBeenCalledTimes(2);

      for (const call of metricService.execute.mock.calls) {
        expect(call[1]).toBe(DropProjectionWithoutWaitingOptions);
      }

      expect(DropProjectionWithoutWaitingOptions.useMigrationConnection).toBe(
        true,
      );
      expect(
        DropProjectionWithoutWaitingOptions.clickhouseSettings?.["alter_sync"],
      ).toBe("0");
    });

    test("log each projection it dropped", async () => {
      await new DropTraceByIdAndExceptionGroupProjections().migrate();

      expect(loggedMessages(infoSpy)).toEqual([
        "DropTraceByIdAndExceptionGroupProjections: dropped proj_trace_by_id from SpanItemV3Local; no read used it, and ClickHouse takes its files out of each part in the background",
        "DropTraceByIdAndExceptionGroupProjections: dropped proj_exception_group from ExceptionItemV3Local; no read used it, and ClickHouse takes its files out of each part in the background",
      ]);
      expect(loggedMessages(warnSpy)).toEqual([]);
    });
  });

  describe("which tables it touches", () => {
    test("checks that each table exists, then reads its projections, right before dropping from it", async () => {
      await new DropTraceByIdAndExceptionGroupProjections().migrate();

      expect(events).toEqual([
        "exists SpanItemV3Local",
        "projections SpanItemV3Local",
        "drop SpanItemV3Local",
        "exists ExceptionItemV3Local",
        "projections ExceptionItemV3Local",
        "drop ExceptionItemV3Local",
      ]);
    });

    test("skips a table that does not exist, and still drops from the other", async () => {
      missingTables.add("SpanItemV3Local");

      await new DropTraceByIdAndExceptionGroupProjections().migrate();

      expect(executedStatements()).toEqual([dropStatement(EXCEPTIONS)]);
      expect(events).not.toContain("projections SpanItemV3Local");
      expect(loggedMessages(infoSpy)).toContain(
        "DropTraceByIdAndExceptionGroupProjections: SpanItemV3Local does not exist; nothing to drop.",
      );
    });

    test("leaves a fresh install alone: no statement where the projection is not there, as even IF EXISTS would queue a mutation over every part", async () => {
      projectionsOf = {
        SpanItemV3Local: projectionNames(Span),
        ExceptionItemV3Local: projectionNames(ExceptionInstance),
      };

      await new DropTraceByIdAndExceptionGroupProjections().migrate();

      expect(executedStatements()).toEqual([]);
      expect(loggedMessages(infoSpy)).toEqual([
        "DropTraceByIdAndExceptionGroupProjections: SpanItemV3Local has no proj_trace_by_id; nothing to drop.",
        "DropTraceByIdAndExceptionGroupProjections: ExceptionItemV3Local has no proj_exception_group; nothing to drop.",
      ]);
    });

    test("never reads or alters any other table", async () => {
      await new DropTraceByIdAndExceptionGroupProjections().migrate();

      const touched: Set<string> = new Set<string>(
        events.map((event: string): string => {
          return event.split(" ")[1]!;
        }),
      );

      expect(Array.from(touched)).toEqual([
        "SpanItemV3Local",
        "ExceptionItemV3Local",
      ]);
    });
  });

  describe("when a table cannot be changed", () => {
    test("keeps going, then fails naming the table and why", async () => {
      failingDrops.set(
        "SpanItemV3Local",
        new Error("Code: 999. Coordination error"),
      );

      const error: Error = await migrationError();

      expect(executedStatements()).toEqual([
        dropStatement(SPANS),
        dropStatement(EXCEPTIONS),
      ]);
      expect(error.message).toBe(
        "DropTraceByIdAndExceptionGroupProjections: could not drop from SpanItemV3Local: Code: 999. Coordination error",
      );
    });

    test("names every table that failed", async () => {
      failingDrops.set("SpanItemV3Local", new Error("first"));
      failingReads.set("ExceptionItemV3Local", new Error("second"));

      const error: Error = await migrationError();

      expect(error.message).toBe(
        "DropTraceByIdAndExceptionGroupProjections: could not drop from SpanItemV3Local: first; ExceptionItemV3Local: second",
      );
    });

    test("treats a failed read of the projections as a failure, not as a table without the projection", async () => {
      failingReads.set("ExceptionItemV3Local", new Error("Code: 159. Timeout"));

      const error: Error = await migrationError();

      expect(executedStatements()).toEqual([dropStatement(SPANS)]);
      expect(error.message).toContain(
        "ExceptionItemV3Local: Code: 159. Timeout",
      );
    });

    test("reports a rejection that is not an Error", async () => {
      failingDrops.set("ExceptionItemV3Local", "socket hang up");

      const error: Error = await migrationError();

      expect(error.message).toBe(
        "DropTraceByIdAndExceptionGroupProjections: could not drop from ExceptionItemV3Local: socket hang up",
      );
    });

    test("logs the failure, and does not claim to have dropped from that table", async () => {
      failingDrops.set("SpanItemV3Local", new Error("boom"));

      await migrationError();

      expect(loggedMessages(errorSpy)).toContain(
        "DropTraceByIdAndExceptionGroupProjections: failed on SpanItemV3Local:",
      );
      expect(
        loggedMessages(infoSpy).filter((message: string): boolean => {
          return message.includes("from SpanItemV3Local");
        }),
      ).toEqual([]);
    });
  });

  describe("running again, and rolling back", () => {
    test("a second run finds nothing left to drop, and issues nothing", async () => {
      await new DropTraceByIdAndExceptionGroupProjections().migrate();
      metricService.execute.mockClear();

      await new DropTraceByIdAndExceptionGroupProjections().migrate();

      expect(executedStatements()).toEqual([]);
      expect(projectionsOf).toEqual({
        SpanItemV3Local: ["proj_agg_by_service", "proj_hist_by_minute_v2"],
        ExceptionItemV3Local: [],
      });
    });

    test("a run that failed drops only what is left when retried", async () => {
      failingDrops.set("ExceptionItemV3Local", new Error("Keeper is down"));
      await migrationError();

      failingDrops.clear();
      metricService.execute.mockClear();

      await new DropTraceByIdAndExceptionGroupProjections().migrate();

      expect(executedStatements()).toEqual([dropStatement(EXCEPTIONS)]);
    });

    test("rollback puts nothing back", async () => {
      await new DropTraceByIdAndExceptionGroupProjections().rollback();

      expect(metricService.execute).not.toHaveBeenCalled();
      expect(migrationUtil.getProjectionNames).not.toHaveBeenCalled();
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

    test("runs after the migrations that created the V3 tables and last dropped a projection from them, and before the two slots kept last", () => {
      const position: number = registered.indexOf(MIGRATION_NAME);

      for (const earlier of [
        "MigrateTelemetryToV3PrimaryEntityId",
        "DropReplacedHistogramProjections",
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
