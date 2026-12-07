import ObjectID from "Common/Types/ObjectID";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Log from "Common/Models/AnalyticsModels/Log";
import Span from "Common/Models/AnalyticsModels/Span";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import { JSONObject } from "Common/Types/JSON";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ------------------------------------------------------------------
 * DropReplacedHistogramProjections against a real ClickHouse (#12223).
 *
 * The unit suite pins the statements. This one shows what they do. It
 * builds LogItemV3 and SpanItemV3 the way an install created before
 * 4e6e3e60e6a has them: the models' own columns, skip indexes and
 * projections - the _v2 minute histograms among them - and beside each,
 * the minute histogram it replaced, under its old name. Into each it
 * writes two hours of one project's telemetry, from 40 services.
 *
 * Before the migration:
 *
 *   - ClickHouse builds both histograms into every part, and reads the old
 *     log one for a project-wide log histogram: it has no service, so it
 *     is the smaller - what a project-wide histogram gives up with it;
 *   - boot (reconcileProjections) names the two old projections as ones
 *     their models do not declare.
 *
 * After it, on each table: the old projection is gone from the table and,
 * once the mutation ClickHouse queued has run, from every part, without a
 * part being rewritten (each is hard-linked); the _v2 one and the others
 * are all still there, every row too; the log and trace histograms give
 * the same answer as before, read from the _v2 projections; boot names
 * nothing; and a second run, as on a fresh install, issues nothing - not
 * even the mutation over every part a DROP PROJECTION IF EXISTS of a
 * missing projection would queue.
 *
 * It passes on ClickHouse 24.8 as on 26.7. 24.8 has no system.projections,
 * so there the migration, boot and this suite read each table's
 * projections from its definition (#12666).
 *
 * The parts are made wide whatever their size (min_bytes_for_wide_part =
 * 0), as the parts that hold most of a large table are; a compact part,
 * under 10 MiB, is rewritten whole by the drop. The CI server is a single
 * node without a cluster, so ON CLUSTER is left out of the statements and
 * the tables are plain MergeTree; the local table names, the statements
 * and their settings are the migration's own.
 *
 * The App Test workflow provides the ClickHouse server; the guard at the
 * bottom fails the run there if it ever goes missing. Locally:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Workers/DataMigrations/DropReplacedHistogramProjectionsClickhouse.test.ts
 * ------------------------------------------------------------------
 */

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

jest.mock("Common/Server/Utils/AnalyticsDatabase/ClusterConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/AnalyticsDatabase/ClusterConfig",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    onClusterClause: (): string => {
      return "";
    },
  };
});

import LogAggregationService from "Common/Server/Services/LogAggregationService";
import LogService from "Common/Server/Services/LogService";
import MetricService from "Common/Server/Services/MetricService";
import SpanService from "Common/Server/Services/SpanService";
import TraceAggregationService from "Common/Server/Services/TraceAggregationService";
import logger from "Common/Server/Utils/Logger";
import AnalyticsTableManagement from "../../../FeatureSet/Workers/Utils/AnalyticsDatabase/TableManegement";
import DropReplacedHistogramProjections from "../../../FeatureSet/Workers/DataMigrations/DropReplacedHistogramProjections";
import ClickHouseMigrationUtil from "../../../FeatureSet/Workers/DataMigrations/ClickHouseMigrationUtil";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(240000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `drop_replaced_projections_test_${process.pid}_${Date.now()}`;

type ModelType = { new (): AnalyticsBaseModel };

interface TableUnderTest {
  modelType: ModelType;
  // The table the app reads through: LogItemV3, SpanItemV3.
  tableName: string;
  // The local storage table the migration changes.
  localTable: string;
  // The minute histogram it replaced, as the model declared it before.
  old: { name: string; query: string };
  replacement: string;
}

const LOGS: TableUnderTest = {
  modelType: Log,
  tableName: "LogItemV3",
  localTable: "LogItemV3Local",
  old: {
    name: "proj_severity_histogram",
    query:
      "SELECT projectId, severityText, toStartOfInterval(time, INTERVAL 1 MINUTE) AS minute, count() AS cnt GROUP BY projectId, severityText, minute",
  },
  replacement: "proj_severity_histogram_v2",
};

const SPANS: TableUnderTest = {
  modelType: Span,
  tableName: "SpanItemV3",
  localTable: "SpanItemV3Local",
  old: {
    name: "proj_hist_by_minute",
    query:
      "SELECT projectId, toStartOfMinute(startTime) AS minute, primaryEntityId, statusCode, isRootSpan, count() AS cnt GROUP BY projectId, minute, primaryEntityId, statusCode, isRootSpan",
  },
  replacement: "proj_hist_by_minute_v2",
};

const TABLES: Array<TableUnderTest> = [LOGS, SPANS];

const SERVICES: number = 40;
const MINUTES: number = 120;
const SEVERITIES: Array<string> = ["Information", "Warning", "Error"];
// Log rows of one service, minute and severity.
const LOGS_PER_GROUP: number = 5;
// Spans of one service and minute: twice each of four kinds.
const SPANS_PER_MINUTE: number = 8;

const LOG_ROWS: number =
  SERVICES * MINUTES * SEVERITIES.length * LOGS_PER_GROUP;
const SPAN_ROWS: number = SERVICES * MINUTES * SPANS_PER_MINUTE;

const POLL_INTERVAL_MS: number = 250;
const WAIT_LIMIT_MS: number = 120000;

const projectId: ObjectID = ObjectID.generate();

interface Part {
  name: string;
  rows: number;
}

interface ProjectionPart {
  parent: string;
  name: string;
  rows: number;
}

interface HistogramRun {
  rows: Array<JSONObject>;
  projections: Array<string>;
}

integration("DropReplacedHistogramProjections against ClickHouse", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  // Where the window of telemetry starts: 10:00 yesterday, server time.
  let windowStart: Date;

  // What each service this points at the test database was connected to.
  const saved: Map<
    typeof MetricService | typeof LogService | typeof SpanService,
    Pick<
      typeof MetricService,
      | "database"
      | "databaseClient"
      | "migrationDatabase"
      | "migrationDatabaseClient"
    >
  > = new Map();

  // The histograms before the migration, to compare with after it.
  let logHistogramBefore: HistogramRun;
  let traceHistogramBefore: HistogramRun;
  let partsBefore: Map<string, Array<Part>>;

  async function rows<T>(
    query: string,
    params: Record<string, unknown> = {},
  ): Promise<Array<T>> {
    const result: Awaited<ReturnType<ClickhouseClient["query"]>> =
      await client.query({
        query: query,
        format: "JSONEachRow",
        query_params: params,
      });

    return (await result.json()) as Array<T>;
  }

  async function count(query: string): Promise<number> {
    const result: Array<{ v: string | number }> = await rows<{
      v: string | number;
    }>(`SELECT toUInt64(${query}) AS v`);

    return Number(result[0]?.v);
  }

  /*
   * The projections a table declares, as the migration reads them: from
   * system.projections, or from the table's definition on a server without
   * it (ClickHouse 24.8).
   */
  async function projectionsOf(table: TableUnderTest): Promise<Array<string>> {
    return ClickHouseMigrationUtil.getProjectionNames(table.localTable);
  }

  // The parts that hold rows; a mutated part comes back under a new name.
  async function partsOf(table: TableUnderTest): Promise<Array<Part>> {
    return rows<Part>(
      `SELECT name, toUInt32(rows) AS rows FROM system.parts WHERE database = '${database}' AND table = '${table.localTable}' AND active AND rows > 0 ORDER BY name`,
    );
  }

  async function projectionPartsOf(
    table: TableUnderTest,
  ): Promise<Array<ProjectionPart>> {
    return rows<ProjectionPart>(
      `SELECT parent_name AS parent, name, toUInt32(rows) AS rows FROM system.projection_parts WHERE database = '${database}' AND table = '${table.localTable}' AND active ORDER BY name, parent`,
    );
  }

  async function pendingMutations(table: TableUnderTest): Promise<number> {
    return count(
      `(SELECT count() FROM system.mutations WHERE database = '${database}' AND table = '${table.localTable}' AND NOT is_done)`,
    );
  }

  async function mutationCommands(
    table: TableUnderTest,
  ): Promise<Array<string>> {
    const result: Array<{ command: string }> = await rows<{
      command: string;
    }>(
      `SELECT command FROM system.mutations WHERE database = '${database}' AND table = '${table.localTable}' ORDER BY create_time, mutation_id`,
    );

    // 26.x shows a mutation's command in parentheses.
    return result.map((row: { command: string }): string => {
      return row.command.replace(/^\((.*)\)$/, "$1");
    });
  }

  // What each mutated part of a table read: 0 rows is a hard-linked part.
  async function mutatedPartReads(
    table: TableUnderTest,
  ): Promise<Array<{ part: string; readRows: number }>> {
    await client.command({ query: "SYSTEM FLUSH LOGS" });

    return rows<{ part: string; readRows: number }>(
      `SELECT part_name AS part, toUInt64(read_rows) AS readRows FROM system.part_log WHERE database = '${database}' AND table = '${table.localTable}' AND event_type = 'MutatePart' ORDER BY part`,
    );
  }

  async function waitFor(
    description: string,
    condition: () => Promise<boolean>,
  ): Promise<void> {
    const deadline: number = Date.now() + WAIT_LIMIT_MS;

    while (!(await condition())) {
      if (Date.now() > deadline) {
        throw new Error(`Timed out waiting for ${description}`);
      }

      await new Promise((resolve: (value: unknown) => void) => {
        setTimeout(resolve, POLL_INTERVAL_MS);
      });
    }
  }

  /*
   * Runs a statement as its service builds it, on the local table: the
   * service names the Distributed table, which a single node has not got.
   */
  async function runOnLocalTable(
    statement: Statement,
    table: TableUnderTest,
  ): Promise<HistogramRun> {
    const params: Record<string, unknown> = { ...statement.query_params };
    const tableParams: Array<string> = Object.keys(params).filter(
      (key: string): boolean => {
        return params[key] === table.tableName;
      },
    );

    expect(tableParams).toHaveLength(1);
    params[tableParams[0]!] = table.localTable;

    const queryId: string = `drop-replaced-${ObjectID.generate().toString()}`;

    const result: Awaited<ReturnType<ClickhouseClient["query"]>> =
      await client.query({
        query: statement.query,
        query_params: params,
        query_id: queryId,
        format: "JSONEachRow",
      });
    const answer: Array<JSONObject> =
      (await result.json()) as Array<JSONObject>;

    await client.command({ query: "SYSTEM FLUSH LOGS" });

    const logged: Array<{ projections: Array<string> }> = await rows<{
      projections: Array<string>;
    }>(
      "SELECT projections FROM system.query_log WHERE query_id = {queryId:String} AND type = 'QueryFinish'",
      { queryId },
    );

    return {
      rows: answer,
      projections: (logged[0]?.projections || []).map(
        (name: string): string => {
          // database.table.projection
          return name.split(".").pop()!;
        },
      ),
    };
  }

  function histogramWindow(): { startTime: Date; endTime: Date } {
    return {
      startTime: new Date(windowStart.getTime() - 60 * 60 * 1000),
      endTime: new Date(windowStart.getTime() + 3 * 60 * 60 * 1000),
    };
  }

  // The Logs page's histogram of the whole project, by the hour.
  async function logHistogram(): Promise<HistogramRun> {
    const statement: Statement = (
      LogAggregationService as unknown as {
        buildHistogramStatement: (request: JSONObject) => Statement;
      }
    ).buildHistogramStatement({
      projectId: projectId,
      ...histogramWindow(),
      bucketSizeInMinutes: 60,
    } as unknown as JSONObject);

    return runOnLocalTable(statement, LOGS);
  }

  // The Traces page's histogram of the whole project, by the hour.
  async function traceHistogram(): Promise<HistogramRun> {
    const statement: Statement = (
      TraceAggregationService as unknown as {
        buildHistogramStatement: (request: JSONObject) => Statement;
      }
    ).buildHistogramStatement({
      projectId: projectId,
      ...histogramWindow(),
      bucketSizeInMinutes: 60,
    } as unknown as JSONObject);

    return runOnLocalTable(statement, SPANS);
  }

  async function reconcileProjections(
    service: typeof LogService | typeof SpanService,
  ): Promise<void> {
    await (
      AnalyticsTableManagement as unknown as {
        reconcileProjections: (s: unknown) => Promise<void>;
      }
    ).reconcileProjections(service);
  }

  // What boot warns about these two tables.
  async function bootWarnings(): Promise<Array<string>> {
    jest.mocked(logger.warn).mockClear();

    await reconcileProjections(LogService);
    await reconcileProjections(SpanService);

    return jest
      .mocked(logger.warn)
      .mock.calls.map((call: Array<unknown>): string => {
        return String(call[0]);
      });
  }

  async function createUpgradedTable(table: TableUnderTest): Promise<void> {
    const model: AnalyticsBaseModel = new table.modelType();
    const generator: StatementGenerator<AnalyticsBaseModel> =
      new StatementGenerator<AnalyticsBaseModel>({
        modelType: table.modelType,
        database: clickhouse,
      });

    // The model's columns, skip indexes and projections, as boot made them...
    const columns: Statement = generator.toColumnsCreateStatement(
      model.tableColumns,
    );

    await client.command({
      query: `CREATE TABLE ${database}.${table.localTable} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")}) SETTINGS ${model.tableSettings}, min_bytes_for_wide_part = 0`,
      query_params: columns.query_params,
    });

    // ...and the histogram the model declared before 4e6e3e60e6a.
    await client.command({
      query: `ALTER TABLE ${database}.${table.localTable} ADD PROJECTION ${table.old.name} (${table.old.query})`,
    });
  }

  beforeAll(async (): Promise<void> => {
    const url: URL = new URL(endpoint!);

    if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
      throw new Error(
        "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
      );
    }

    const options: ClickHouseClientConfigOptions = {
      url: `${url.protocol}//${url.host}`,
      username: decodeURIComponent(url.username) || "default",
      password: decodeURIComponent(url.password),
      database: database,
      request_timeout: 60000,
    };

    // connect() creates the database it is pointed at.
    clickhouse = new ClickhouseDatabase(options);
    client = await clickhouse.connect(options);

    for (const service of [MetricService, LogService, SpanService]) {
      saved.set(service, {
        database: service.database,
        databaseClient: service.databaseClient,
        migrationDatabase: service.migrationDatabase,
        migrationDatabaseClient: service.migrationDatabaseClient,
      });

      service.database = clickhouse;
      service.databaseClient = client;
      service.migrationDatabase = clickhouse;
      service.migrationDatabaseClient = client;
    }

    const day: Array<{ start: number }> = await rows<{ start: number }>(
      "SELECT toUnixTimestamp(toStartOfDay(now() - INTERVAL 1 DAY) + INTERVAL 10 HOUR) AS start",
    );
    windowStart = new Date(Number(day[0]!.start) * 1000);

    for (const table of TABLES) {
      await createUpgradedTable(table);
    }

    // One insert each, so one part each: every row in the same day.
    await client.command({
      query: `INSERT INTO ${database}.LogItemV3Local (projectId, time, primaryEntityId, severityText, body)
        SELECT {projectId:String},
          toDateTime64({start:UInt32}, 9) + toIntervalMinute(intDiv(number, ${SERVICES * SEVERITIES.length * LOGS_PER_GROUP})) + toIntervalSecond(number % ${LOGS_PER_GROUP}),
          concat('service-', toString(intDiv(number, ${SEVERITIES.length * LOGS_PER_GROUP}) % ${SERVICES})),
          [${SEVERITIES.map((severity: string): string => {
            return `'${severity}'`;
          }).join(
            ", ",
          )}][intDiv(number, ${LOGS_PER_GROUP}) % ${SEVERITIES.length} + 1],
          'GET /api/status 200'
        FROM numbers(${LOG_ROWS})`,
      query_params: {
        projectId: projectId.toString(),
        start: Math.floor(windowStart.getTime() / 1000),
      },
    });

    /*
     * Each service and minute: a root span, an entry span under it, an
     * internal span, and an internal span that failed with an exception -
     * twice.
     */
    await client.command({
      query: `INSERT INTO ${database}.SpanItemV3Local (projectId, startTime, primaryEntityId, traceId, spanId, name, statusCode, isRootSpan, isEntrySpan, hasException, durationUnixNano)
        SELECT {projectId:String},
          toDateTime64({start:UInt32}, 9) + toIntervalMinute(intDiv(number, ${SERVICES * SPANS_PER_MINUTE})) + toIntervalSecond(number % ${SPANS_PER_MINUTE}),
          concat('service-', toString(intDiv(number, ${SPANS_PER_MINUTE}) % ${SERVICES})),
          hex(cityHash64(intDiv(number, 4))),
          hex(cityHash64(number)),
          'GET /api/status',
          if(number % 4 = 3, 2, 0),
          number % 4 = 0,
          number % 4 IN (0, 1),
          number % 4 = 3,
          1000000
        FROM numbers(${SPAN_ROWS})`,
      query_params: {
        projectId: projectId.toString(),
        start: Math.floor(windowStart.getTime() / 1000),
      },
    });
  });

  afterAll(async (): Promise<void> => {
    for (const [service, original] of saved) {
      Object.assign(service, original);
    }

    if (client) {
      await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
    }

    if (clickhouse) {
      await clickhouse.disconnect();
    }
  });

  test("before it: each table builds its old histogram and the _v2 one into every part", async () => {
    expect(await projectionsOf(LOGS)).toEqual([
      "proj_severity_histogram",
      "proj_severity_histogram_v2",
    ]);
    expect(await projectionsOf(SPANS)).toEqual([
      "proj_agg_by_service",
      "proj_hist_by_minute",
      "proj_hist_by_minute_v2",
    ]);

    partsBefore = new Map<string, Array<Part>>();

    for (const table of TABLES) {
      const parts: Array<Part> = await partsOf(table);
      partsBefore.set(table.localTable, parts);

      const built: Array<string> = (await projectionPartsOf(table)).map(
        (part: ProjectionPart): string => {
          return part.name;
        },
      );

      expect(built).toEqual(expect.arrayContaining([table.old.name]));
      expect(built).toEqual(expect.arrayContaining([table.replacement]));
    }

    expect(
      await count(`(SELECT count() FROM ${database}.LogItemV3Local)`),
    ).toBe(LOG_ROWS);
    expect(
      await count(`(SELECT count() FROM ${database}.SpanItemV3Local)`),
    ).toBe(SPAN_ROWS);
  });

  test("before it: the old log histogram is the smaller - it has no service - so a project-wide log histogram reads it", async () => {
    const projectionParts: Array<ProjectionPart> =
      await projectionPartsOf(LOGS);
    const rowsOf: (name: string) => number = (name: string): number => {
      return projectionParts
        .filter((part: ProjectionPart): boolean => {
          return part.name === name;
        })
        .reduce((total: number, part: ProjectionPart): number => {
          return total + Number(part.rows);
        }, 0);
    };

    // A row per minute and severity, against one per service as well.
    expect(rowsOf("proj_severity_histogram")).toBe(MINUTES * SEVERITIES.length);
    expect(rowsOf("proj_severity_histogram_v2")).toBe(
      SERVICES * MINUTES * SEVERITIES.length,
    );

    logHistogramBefore = await logHistogram();
    traceHistogramBefore = await traceHistogram();

    expect(logHistogramBefore.projections).toEqual(["proj_severity_histogram"]);
    // The span one reads one of the two minute histograms.
    expect(traceHistogramBefore.projections).toEqual([
      expect.stringMatching(/^proj_hist_by_minute(_v2)?$/),
    ]);
  });

  test("before it: boot names each old projection as one its model does not declare", async () => {
    expect(await bootWarnings()).toEqual([
      `Projection proj_severity_histogram on LogItemV3Local is not declared by the model of LogItemV3, yet ClickHouse still builds it on every insert and merge. If no data migration drops it, drop it with: ALTER TABLE \`${database}\`.\`LogItemV3Local\` DROP PROJECTION \`proj_severity_histogram\``,
      `Projection proj_hist_by_minute on SpanItemV3Local is not declared by the model of SpanItemV3, yet ClickHouse still builds it on every insert and merge. If no data migration drops it, drop it with: ALTER TABLE \`${database}\`.\`SpanItemV3Local\` DROP PROJECTION \`proj_hist_by_minute\``,
    ]);

    // ...and changes nothing: the projections the models declare are there.
    expect(await mutationCommands(LOGS)).toEqual([]);
    expect(await mutationCommands(SPANS)).toEqual([]);
  });

  test("the migration drops each old projection from the table at once, and rewrites nothing", async () => {
    await new DropReplacedHistogramProjections().migrate();

    expect(await projectionsOf(LOGS)).toEqual(["proj_severity_histogram_v2"]);
    expect(await projectionsOf(SPANS)).toEqual([
      "proj_agg_by_service",
      "proj_hist_by_minute_v2",
    ]);

    // One mutation each, to take the files out of the parts.
    expect(await mutationCommands(LOGS)).toEqual([
      "DROP PROJECTION IF EXISTS proj_severity_histogram",
    ]);
    expect(await mutationCommands(SPANS)).toEqual([
      "DROP PROJECTION IF EXISTS proj_hist_by_minute",
    ]);

    for (const table of TABLES) {
      await waitFor(`the drop on ${table.localTable} to finish`, async () => {
        return (await pendingMutations(table)) === 0;
      });

      // Every part hard-linked into a copy without the old projection.
      const reads: Array<{ part: string; readRows: number }> =
        await mutatedPartReads(table);

      expect(reads.length).toBeGreaterThan(0);

      for (const read of reads) {
        expect({ ...read, readRows: Number(read.readRows) }).toEqual({
          part: read.part,
          readRows: 0,
        });
      }
    }
  });

  test("after it: no part holds the old projections; every part still holds the others, and every row is there", async () => {
    for (const table of TABLES) {
      const built: Array<ProjectionPart> = await projectionPartsOf(table);
      const parts: Array<Part> = await partsOf(table);

      expect(
        built.filter((part: ProjectionPart): boolean => {
          return part.name === table.old.name;
        }),
      ).toEqual([]);

      for (const name of await projectionsOf(table)) {
        expect(
          built
            .filter((part: ProjectionPart): boolean => {
              return part.name === name;
            })
            .map((part: ProjectionPart): string => {
              return part.parent;
            }),
        ).toEqual(
          parts.map((part: Part): string => {
            return part.name;
          }),
        );
      }

      // The same parts, each under its mutation's new name, the same rows.
      expect(
        parts.map((part: Part): number => {
          return Number(part.rows);
        }),
      ).toEqual(
        partsBefore.get(table.localTable)!.map((part: Part): number => {
          return Number(part.rows);
        }),
      );
    }

    expect(
      await count(`(SELECT count() FROM ${database}.LogItemV3Local)`),
    ).toBe(LOG_ROWS);
    expect(
      await count(`(SELECT count() FROM ${database}.SpanItemV3Local)`),
    ).toBe(SPAN_ROWS);
  });

  test("after it: the log and trace histograms give the same answer, read from the _v2 projections", async () => {
    const logs: HistogramRun = await logHistogram();
    const traces: HistogramRun = await traceHistogram();

    expect(logs.projections).toEqual(["proj_severity_histogram_v2"]);
    expect(traces.projections).toEqual(["proj_hist_by_minute_v2"]);

    expect(logs.rows).toEqual(logHistogramBefore.rows);
    expect(traces.rows).toEqual(traceHistogramBefore.rows);

    // Every row written, in the hours they were written in.
    const total: (run: HistogramRun) => number = (
      run: HistogramRun,
    ): number => {
      return run.rows.reduce((sum: number, row: JSONObject): number => {
        return sum + Number(row["cnt"]);
      }, 0);
    };

    expect(total(logs)).toBe(LOG_ROWS);
    expect(total(traces)).toBe(SPAN_ROWS);
    expect(logs.rows).toHaveLength(2 * SEVERITIES.length);
  });

  test("after it: boot names nothing", async () => {
    expect(await bootWarnings()).toEqual([]);
  });

  test("a second run - or a fresh install's first - issues nothing, not even a mutation", async () => {
    await new DropReplacedHistogramProjections().migrate();

    expect(await mutationCommands(LOGS)).toHaveLength(1);
    expect(await mutationCommands(SPANS)).toHaveLength(1);
    expect(await projectionsOf(LOGS)).toEqual(["proj_severity_histogram_v2"]);
  });

  test("a table that does not exist is skipped, not a failure", async () => {
    await client.command({
      query: `DROP TABLE ${database}.SpanItemV3Local SYNC`,
    });

    await expect(
      new DropReplacedHistogramProjections().migrate(),
    ).resolves.toBeUndefined();

    expect(await mutationCommands(LOGS)).toHaveLength(1);
  });
});

describe("drop replaced histogram projections ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
