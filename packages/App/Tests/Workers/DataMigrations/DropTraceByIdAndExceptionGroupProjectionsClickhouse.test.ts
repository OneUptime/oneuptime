import ObjectID from "Common/Types/ObjectID";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import ExceptionInstance from "Common/Models/AnalyticsModels/ExceptionInstance";
import Span from "Common/Models/AnalyticsModels/Span";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import {
  SQL,
  Statement,
} from "Common/Server/Utils/AnalyticsDatabase/Statement";
import TableColumnType from "Common/Types/AnalyticsDatabase/TableColumnType";
import AnalyticsTableName from "Common/Types/AnalyticsDatabase/AnalyticsTableName";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { JSONObject } from "Common/Types/JSON";
import ServiceType from "Common/Types/Telemetry/ServiceType";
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
 * DropTraceByIdAndExceptionGroupProjections against a real ClickHouse
 * (#12231).
 *
 * The unit suite pins the statements. This one shows that no read used
 * the two projections, and what the drop does. It builds SpanItemV3 and
 * ExceptionItemV3 the way an install created before #12231 has them: the
 * models' own columns, skip indexes and projections, and beside them the
 * projection each table carried, under its old name. Into each it writes
 * two hours of one project's telemetry from 20 services.
 *
 * Then it runs the reads that might have used them - by-trace reads of
 * spans, and exception reads that count by fingerprint, type and
 * service - each built by the code that issues it, and asks ClickHouse's
 * query log which projections each read:
 *
 *   - the trace page's list and exact count of a trace's spans;
 *   - SpanService.findSpansOfTraces, which the AI reads traces with;
 *   - the check an LLM connection makes for spans it already imported,
 *     the one read of spans that names only columns proj_trace_by_id has;
 *   - the activation backfill's first-row reads of both tables;
 *   - countPerFingerprint, and the exception histogram and facets.
 *
 * None reads either projection. A read of only the columns each holds can
 * read it, and the query log names it when it does. After the
 * migration: both are gone from the tables and, once the mutation
 * ClickHouse queued has run, from every part, without a part being
 * rewritten (each is hard-linked); every row is there, the other
 * projections too; each read gives the same answer from the same rows;
 * the tables take less disk; boot names nothing; and a second run issues
 * nothing.
 *
 * It passes on ClickHouse 24.8 as on 26.7. 24.8 has no system.projections,
 * so there the migration reads each table's projections from its
 * definition, and boot names none.
 *
 * The parts are made wide whatever their size (min_bytes_for_wide_part =
 * 0), as the parts that hold most of a large table are. The CI server is a
 * single node without a cluster, so ON CLUSTER is left out of the
 * statements, the tables are plain MergeTree, and each read runs on the
 * local table its Distributed one reads.
 *
 * The App Test workflow provides the ClickHouse server; the guard at the
 * bottom fails the run there if it ever goes missing. Locally:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Workers/DataMigrations/DropTraceByIdAndExceptionGroupProjectionsClickhouse.test.ts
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

import ExceptionAggregationService from "Common/Server/Services/ExceptionAggregationService";
import ExceptionInstanceService from "Common/Server/Services/ExceptionInstanceService";
import MetricService from "Common/Server/Services/MetricService";
import SpanService from "Common/Server/Services/SpanService";
import TelemetryMilestoneBackfill, {
  TELEMETRY_MILESTONE_BACKFILL_TABLES,
  TelemetryMilestoneBackfillTable,
} from "Common/Server/Utils/Activation/TelemetryMilestoneBackfill";
import LlmConnectionPullRunner from "Common/Server/Utils/LlmObservability/LlmConnectionPullRunner";
import logger from "Common/Server/Utils/Logger";
import AnalyticsTableManagement from "../../../FeatureSet/Workers/Utils/AnalyticsDatabase/TableManegement";
import ClickHouseMigrationUtil from "../../../FeatureSet/Workers/DataMigrations/ClickHouseMigrationUtil";
import DropTraceByIdAndExceptionGroupProjections from "../../../FeatureSet/Workers/DataMigrations/DropTraceByIdAndExceptionGroupProjections";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(240000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `drop_trace_by_id_test_${process.pid}_${Date.now()}`;

type ModelType = { new (): AnalyticsBaseModel };

interface TableUnderTest {
  modelType: ModelType;
  // The table the app reads through: SpanItemV3, ExceptionItemV3.
  tableName: string;
  // The local storage table the migration changes.
  localTable: string;
  // The projection no read uses, as the model declared it before #12231.
  old: { name: string; query: string };
}

const SPANS: TableUnderTest = {
  modelType: Span,
  tableName: "SpanItemV3",
  localTable: "SpanItemV3Local",
  old: {
    name: "proj_trace_by_id",
    query:
      "SELECT projectId, traceId, startTime, primaryEntityId, spanId, parentSpanId, name, durationUnixNano, statusCode, hasException ORDER BY (projectId, traceId, startTime)",
  },
};

const EXCEPTIONS: TableUnderTest = {
  modelType: ExceptionInstance,
  tableName: "ExceptionItemV3",
  localTable: "ExceptionItemV3Local",
  old: {
    name: "proj_exception_group",
    query:
      "SELECT projectId, primaryEntityId, fingerprint, exceptionType, count() AS cnt, max(time) AS last_seen GROUP BY projectId, primaryEntityId, fingerprint, exceptionType",
  },
};

const TABLES: Array<TableUnderTest> = [SPANS, EXCEPTIONS];

const SERVICES: number = 20;
const TRACES: number = 1500;
const SPANS_PER_TRACE: number = 6;
const SPAN_ROWS: number = TRACES * SPANS_PER_TRACE;
const FINGERPRINTS: number = 30;
const OCCURRENCES: number = 10;
const EXCEPTION_ROWS: number = SERVICES * FINGERPRINTS * OCCURRENCES;
// The window the rows are spread over: two hours.
const WINDOW_SECONDS: number = 2 * 60 * 60;

const POLL_INTERVAL_MS: number = 250;
const WAIT_LIMIT_MS: number = 120000;

const projectId: ObjectID = ObjectID.generate();
const serviceIds: Array<ObjectID> = Array.from(
  { length: SERVICES },
  (): ObjectID => {
    return ObjectID.generate();
  },
);

// What the trace page selects (TraceExplorer's SPAN_SELECT).
const TRACE_PAGE_SELECT: JSONObject = {
  startTime: true,
  endTime: true,
  startTimeUnixNano: true,
  endTimeUnixNano: true,
  name: true,
  traceId: true,
  parentSpanId: true,
  spanId: true,
  kind: true,
  primaryEntityId: true,
  durationUnixNano: true,
  statusCode: true,
  hasException: true,
  k8sPodEntityKey: true,
};

interface Read {
  rows: Array<JSONObject>;
  projections: Array<string>;
  readRows: number;
}

interface Part {
  name: string;
  rows: number;
}

type ReadName =
  | "trace page list"
  | "trace page count"
  | "spans of traces"
  | "imported span check"
  | "first span of each project"
  | "first span of a project"
  | "count per fingerprint"
  | "exception histogram"
  | "fingerprint facet"
  | "exception type facet"
  | "service facet"
  | "first exception of each project"
  | "first exception of a project";

const SPAN_READS: Array<ReadName> = [
  "trace page list",
  "trace page count",
  "spans of traces",
  "imported span check",
  "first span of each project",
  "first span of a project",
];

const EXCEPTION_READS: Array<ReadName> = [
  "count per fingerprint",
  "exception histogram",
  "fingerprint facet",
  "exception type facet",
  "service facet",
  "first exception of each project",
  "first exception of a project",
];

integration(
  "DropTraceByIdAndExceptionGroupProjections against ClickHouse",
  () => {
    let clickhouse: ClickhouseDatabase;
    let client: ClickhouseClient;
    // Where the window of telemetry starts: 10:00 yesterday, server time.
    let windowStart: Date;
    // A trace in the middle of the window, and two more.
    let traceIds: Array<string>;
    // Spans of one service, some imported already and some not.
    let spanIdsOfService: Array<string>;

    // What each service this points at the test database was connected to.
    const saved: Map<
      | typeof MetricService
      | typeof SpanService
      | typeof ExceptionInstanceService,
      Pick<
        typeof MetricService,
        | "database"
        | "databaseClient"
        | "migrationDatabase"
        | "migrationDatabaseClient"
      >
    > = new Map();

    // Whether the server has system.projections: ClickHouse 24.8 has not.
    let serverListsProjections: boolean;

    // Each read before the migration, to compare with after it.
    const before: Map<ReadName, Read> = new Map();
    let bytesBefore: Map<string, number>;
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
     * system.projections, or from the table's definition on a server
     * without it. The test after the data is written checks the two agree.
     */
    async function projectionsOf(
      table: TableUnderTest,
    ): Promise<Array<string>> {
      return ClickHouseMigrationUtil.getProjectionNames(table.localTable);
    }

    // Both ways of reading a table's projections, where the server has both.
    async function projectionsBothWays(table: TableUnderTest): Promise<{
      listed: Array<string> | null;
      fromDefinition: Array<string>;
    }> {
      const definition: Array<{ create_table_query: string }> = await rows<{
        create_table_query: string;
      }>(
        `SELECT create_table_query FROM system.tables WHERE database = '${database}' AND name = '${table.localTable}'`,
      );
      const listed: Array<{ name: string }> | null = serverListsProjections
        ? await rows<{ name: string }>(
            `SELECT name FROM system.projections WHERE database = '${database}' AND table = '${table.localTable}' ORDER BY name`,
          )
        : null;

      return {
        listed:
          listed?.map((row: { name: string }): string => {
            return row.name;
          }) ?? null,
        fromDefinition: ClickHouseMigrationUtil.getProjectionNamesOfDefinition(
          definition[0]!.create_table_query,
        ),
      };
    }

    // The parts that hold rows; a mutated part comes back under a new name.
    async function partsOf(table: TableUnderTest): Promise<Array<Part>> {
      return rows<Part>(
        `SELECT name, toUInt32(rows) AS rows FROM system.parts WHERE database = '${database}' AND table = '${table.localTable}' AND active AND rows > 0 ORDER BY name`,
      );
    }

    async function builtProjections(
      table: TableUnderTest,
    ): Promise<Array<string>> {
      const result: Array<{ name: string }> = await rows<{ name: string }>(
        `SELECT DISTINCT name FROM system.projection_parts WHERE database = '${database}' AND table = '${table.localTable}' AND active ORDER BY name`,
      );

      return result.map((row: { name: string }): string => {
        return row.name;
      });
    }

    // What the table's active parts take on disk, their projections' files included.
    async function bytesOnDisk(table: TableUnderTest): Promise<number> {
      return count(
        `(SELECT sum(bytes_on_disk) FROM system.parts WHERE database = '${database}' AND table = '${table.localTable}' AND active)`,
      );
    }

    async function pendingMutations(table: TableUnderTest): Promise<number> {
      return count(
        `(SELECT count() FROM system.mutations WHERE database = '${database}' AND table = '${table.localTable}' AND NOT is_done)`,
      );
    }

    async function mutationCount(table: TableUnderTest): Promise<number> {
      return count(
        `(SELECT count() FROM system.mutations WHERE database = '${database}' AND table = '${table.localTable}')`,
      );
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
     * Runs a statement as its code builds it, on the local table: the code
     * names the Distributed table, which a single node has not got - as a
     * parameter, or written into the query.
     */
    async function runOnLocalTables(statement: Statement): Promise<Read> {
      const params: Record<string, unknown> = { ...statement.query_params };

      for (const key of Object.keys(params)) {
        for (const table of TABLES) {
          if (params[key] === table.tableName) {
            params[key] = table.localTable;
          }
        }
      }

      const query: string = statement.query.replace(
        /\b(SpanItemV3|ExceptionItemV3)\b/g,
        "$1Local",
      );

      const queryId: string = `drop-trace-by-id-${ObjectID.generate().toString()}`;

      const result: Awaited<ReturnType<ClickhouseClient["query"]>> =
        await client.query({
          query: query,
          query_params: params,
          query_id: queryId,
          format: "JSONEachRow",
        });
      const answer: Array<JSONObject> =
        (await result.json()) as Array<JSONObject>;

      await client.command({ query: "SYSTEM FLUSH LOGS" });

      const logged: Array<{ projections: Array<string>; readRows: string }> =
        await rows<{ projections: Array<string>; readRows: string }>(
          "SELECT projections, toString(read_rows) AS readRows FROM system.query_log WHERE query_id = {queryId:String} AND type = 'QueryFinish'",
          { queryId },
        );

      expect(logged).toHaveLength(1);

      return {
        rows: answer,
        projections: logged[0]!.projections.map((name: string): string => {
          // database.table.projection
          return name.split(".").pop()!;
        }),
        readRows: Number(logged[0]!.readRows),
      };
    }

    // The statement a read hands SpanService.executeQuery, without running it.
    async function statementOf(
      read: () => Promise<unknown>,
    ): Promise<Statement> {
      const executeQuery: ReturnType<typeof jest.spyOn> = jest
        .spyOn(SpanService, "executeQuery")
        .mockImplementation(async (): Promise<never> => {
          return {
            json: async (): Promise<JSONObject> => {
              return { data: [] };
            },
          } as never;
        });

      try {
        await read();

        expect(executeQuery).toHaveBeenCalledTimes(1);

        return executeQuery.mock.calls[0]![0] as Statement;
      } finally {
        executeQuery.mockRestore();
      }
    }

    function backfillTable(tableName: string): TelemetryMilestoneBackfillTable {
      return TELEMETRY_MILESTONE_BACKFILL_TABLES.find(
        (table: TelemetryMilestoneBackfillTable): boolean => {
          return table.tableName === tableName;
        },
      )!;
    }

    function window(): { startTime: Date; endTime: Date } {
      return {
        startTime: new Date(windowStart.getTime() - 60 * 60 * 1000),
        endTime: new Date(windowStart.getTime() + 3 * 60 * 60 * 1000),
      };
    }

    function exceptionAggregation(): {
      buildHistogramStatement: (request: JSONObject) => Statement;
      buildFacetStatement: (request: JSONObject) => Statement;
    } {
      return ExceptionAggregationService as unknown as {
        buildHistogramStatement: (request: JSONObject) => Statement;
        buildFacetStatement: (request: JSONObject) => Statement;
      };
    }

    async function statementFor(name: ReadName): Promise<Statement> {
      switch (name) {
        case "trace page list":
          return SpanService.toFindStatement({
            query: { projectId: projectId, traceId: traceIds[0]! },
            select: TRACE_PAGE_SELECT,
            sort: { startTimeUnixNano: SortOrder.Ascending },
            limit: 500,
            skip: 0,
            props: { isRoot: true },
          } as never).statement;
        case "trace page count":
          return SpanService.toCountStatement({
            query: { projectId: projectId, traceId: traceIds[0]! },
            exact: true,
            props: { isRoot: true },
          } as never);
        case "spans of traces":
          return statementOf(async (): Promise<unknown> => {
            return SpanService.findSpansOfTraces({
              projectId: projectId,
              traceIds: traceIds,
              ...{
                startedAfter: window().startTime,
                startedBefore: window().endTime,
              },
              attributeKeys: ["http.route"],
              limitPerTrace: 100,
              limit: 1000,
            });
          });
        case "imported span check":
          return statementOf(async (): Promise<unknown> => {
            return LlmConnectionPullRunner.findExistingSpanIds({
              projectId: projectId,
              serviceId: serviceIds[0]!,
              spanIds: spanIdsOfService,
              from: window().startTime,
              to: window().endTime,
            });
          });
        case "first span of each project":
          return TelemetryMilestoneBackfill.getFirstRowsStatement({
            table: backfillTable(AnalyticsTableName.Span),
            projectIds: [projectId.toString()],
          });
        case "first span of a project":
          return TelemetryMilestoneBackfill.getFirstRowOfProjectStatement({
            table: backfillTable(AnalyticsTableName.Span),
            projectId: projectId.toString(),
          });
        case "count per fingerprint":
          return ExceptionInstanceService.toCountPerFingerprintStatement({
            query: {
              projectId: projectId,
              time: new InBetween(window().startTime, window().endTime),
            },
            limit: 100,
          } as never);
        case "exception histogram":
          return exceptionAggregation().buildHistogramStatement({
            projectId: projectId,
            ...window(),
            bucketSizeInMinutes: 60,
          } as unknown as JSONObject);
        case "fingerprint facet":
          return exceptionAggregation().buildFacetStatement({
            projectId: projectId,
            ...window(),
            facetKey: "fingerprint",
          } as unknown as JSONObject);
        case "exception type facet":
          return exceptionAggregation().buildFacetStatement({
            projectId: projectId,
            ...window(),
            facetKey: "exceptionType",
          } as unknown as JSONObject);
        case "service facet":
          return exceptionAggregation().buildFacetStatement({
            projectId: projectId,
            ...window(),
            facetKey: "primaryEntityId",
          } as unknown as JSONObject);
        case "first exception of each project":
          return TelemetryMilestoneBackfill.getFirstRowsStatement({
            table: backfillTable(AnalyticsTableName.ExceptionInstance),
            projectIds: [projectId.toString()],
          });
        case "first exception of a project":
          return TelemetryMilestoneBackfill.getFirstRowOfProjectStatement({
            table: backfillTable(AnalyticsTableName.ExceptionInstance),
            projectId: projectId.toString(),
          });
      }
    }

    async function run(name: ReadName): Promise<Read> {
      return runOnLocalTables(await statementFor(name));
    }

    /*
     * Reads of only the columns each projection holds, which it can answer;
     * `forced` makes the read use it. ClickHouse reads a projection only
     * where it reads fewer granules than the table. 26.7 reads
     * proj_trace_by_id for such a read on its own; 24.8 counts the granules
     * idx_trace_id leaves of the table - one, as many - and reads it only
     * with the skip indexes off.
     */
    function forcing(name: string, forced: boolean): string {
      return forced
        ? ` SETTINGS use_skip_indexes = 0, force_optimize_projection_name = '${name}'`
        : "";
    }

    async function traceByIdRead(forced: boolean): Promise<Read> {
      return runOnLocalTables(
        SQL`SELECT spanId, parentSpanId, name, durationUnixNano FROM `
          .append(`${database}.SpanItemV3`)
          .append(
            SQL` WHERE projectId = ${{
              type: TableColumnType.ObjectID,
              value: projectId,
            }} AND traceId = ${{
              type: TableColumnType.Text,
              value: traceIds[0]!,
            }} ORDER BY spanId`,
          )
          .append(forcing(SPANS.old.name, forced)),
      );
    }

    async function exceptionGroupRead(forced: boolean): Promise<Read> {
      return runOnLocalTables(
        SQL`SELECT fingerprint, count() AS cnt FROM `
          .append(`${database}.ExceptionItemV3`)
          .append(
            SQL` WHERE projectId = ${{
              type: TableColumnType.ObjectID,
              value: projectId,
            }} GROUP BY fingerprint ORDER BY fingerprint`,
          )
          .append(forcing(EXCEPTIONS.old.name, forced)),
      );
    }

    // A read's rows in one order, whatever order it gave them in.
    function sorted(read: Read): Array<string> {
      return read.rows
        .map((row: JSONObject): string => {
          return JSON.stringify(row);
        })
        .sort();
    }

    async function reconcileProjections(
      service: typeof SpanService | typeof ExceptionInstanceService,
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

      await reconcileProjections(SpanService);
      await reconcileProjections(ExceptionInstanceService);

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

      // ...and the projection the model declared before #12231.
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

      for (const service of [
        MetricService,
        SpanService,
        ExceptionInstanceService,
      ]) {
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

      serverListsProjections =
        await ClickHouseMigrationUtil.serverListsProjections();

      const day: Array<{ start: number }> = await rows<{ start: number }>(
        "SELECT toUnixTimestamp(toStartOfDay(now() - INTERVAL 1 DAY) + INTERVAL 10 HOUR) AS start",
      );
      windowStart = new Date(Number(day[0]!.start) * 1000);

      for (const table of TABLES) {
        await createUpgradedTable(table);
      }

      const services: Array<string> = serviceIds.map(
        (serviceId: ObjectID): string => {
          return serviceId.toString();
        },
      );
      const start: number = Math.floor(windowStart.getTime() / 1000);

      /*
       * One insert each, so one part each, every row in the same day and
       * kept for a month. Each trace: a root span and five under it, a
       * millisecond apart, in one service; the traces a second apart or so.
       */
      await client.command({
        query: `INSERT INTO ${database}.SpanItemV3Local (projectId, startTime, endTime, startTimeUnixNano, endTimeUnixNano, durationUnixNano, primaryEntityId, traceId, spanId, parentSpanId, name, kind, statusCode, hasException, isRootSpan, isEntrySpan, retentionDate)
          SELECT projectId, startTime, startTime + toIntervalMillisecond(3), toUInt64(toUnixTimestamp64Nano(startTime)), toUInt64(toUnixTimestamp64Nano(startTime)) + 3000000, 3000000, service, traceId, spanId, if(position = 0, '', rootSpanId), concat('GET /api/', toString(position)), if(position = 0, 'SPAN_KIND_SERVER', 'SPAN_KIND_INTERNAL'), if(trace % 7 = 0 AND position = 5, 2, 0), trace % 7 = 0 AND position = 5, position = 0, position = 0, now() + INTERVAL 30 DAY
          FROM (
            SELECT {projectId:String} AS projectId,
              intDiv(number, ${SPANS_PER_TRACE}) AS trace,
              number % ${SPANS_PER_TRACE} AS position,
              toDateTime64({start:UInt32}, 9) + toIntervalMillisecond(intDiv(number, ${SPANS_PER_TRACE}) * ${Math.floor((WINDOW_SECONDS * 1000) / TRACES)} + number % ${SPANS_PER_TRACE}) AS startTime,
              arrayElement({services:Array(String)}, intDiv(number, ${SPANS_PER_TRACE}) % ${SERVICES} + 1) AS service,
              lower(concat(hex(cityHash64(intDiv(number, ${SPANS_PER_TRACE}), 1)), hex(cityHash64(intDiv(number, ${SPANS_PER_TRACE}), 2)))) AS traceId,
              lower(hex(cityHash64(number, 3))) AS spanId,
              lower(hex(cityHash64(intDiv(number, ${SPANS_PER_TRACE}) * ${SPANS_PER_TRACE}, 3))) AS rootSpanId
            FROM numbers(${SPAN_ROWS})
          )`,
        query_params: {
          projectId: projectId.toString(),
          start: start,
          services: services,
        },
      });

      // Each service: 30 exceptions, of three types, ten times each.
      await client.command({
        query: `INSERT INTO ${database}.ExceptionItemV3Local (projectId, time, primaryEntityId, primaryEntityType, fingerprint, exceptionType, message, environment, escaped, retentionDate)
          SELECT {projectId:String},
            toDateTime64({start:UInt32}, 9) + toIntervalSecond(number % ${WINDOW_SECONDS}),
            arrayElement({services:Array(String)}, intDiv(number, ${FINGERPRINTS * OCCURRENCES}) + 1),
            {serviceType:String},
            lower(hex(cityHash64(intDiv(number, ${FINGERPRINTS * OCCURRENCES}), intDiv(number, ${OCCURRENCES}) % ${FINGERPRINTS}))),
            ['TypeError', 'RangeError', 'TimeoutError'][intDiv(number, ${OCCURRENCES}) % 3 + 1],
            'Something failed',
            ['production', 'staging'][number % 2 + 1],
            number % 4 = 0,
            now() + INTERVAL 30 DAY
          FROM numbers(${EXCEPTION_ROWS})`,
        query_params: {
          projectId: projectId.toString(),
          start: start,
          services: services,
          serviceType: ServiceType.OpenTelemetry,
        },
      });

      const traces: Array<{ traceId: string }> = await rows<{
        traceId: string;
      }>(
        `SELECT DISTINCT traceId FROM ${database}.SpanItemV3Local WHERE isRootSpan ORDER BY startTime LIMIT 3 OFFSET ${Math.floor(TRACES / 2)}`,
      );
      traceIds = traces.map((row: { traceId: string }): string => {
        return row.traceId;
      });

      // Ten spans of the first service, and five it has not got.
      const spans: Array<{ spanId: string }> = await rows<{
        spanId: string;
      }>(
        `SELECT spanId FROM ${database}.SpanItemV3Local WHERE primaryEntityId = {service:String} ORDER BY spanId LIMIT 10`,
        { service: services[0]! },
      );
      spanIdsOfService = [
        ...spans.map((row: { spanId: string }): string => {
          return row.spanId;
        }),
        ...["a", "b", "c", "d", "e"].map((letter: string): string => {
          return letter.repeat(16);
        }),
      ];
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

    test("before it: each table builds its old projection into every part", async () => {
      expect(await projectionsOf(SPANS)).toEqual([
        "proj_agg_by_service",
        "proj_hist_by_minute_v2",
        "proj_trace_by_id",
      ]);
      expect(await projectionsOf(EXCEPTIONS)).toEqual(["proj_exception_group"]);

      partsBefore = new Map<string, Array<Part>>();
      bytesBefore = new Map<string, number>();

      for (const table of TABLES) {
        partsBefore.set(table.localTable, await partsOf(table));
        bytesBefore.set(table.localTable, await bytesOnDisk(table));

        expect(await builtProjections(table)).toContain(table.old.name);
      }

      expect(
        await count(`(SELECT count() FROM ${database}.SpanItemV3Local)`),
      ).toBe(SPAN_ROWS);
      expect(
        await count(`(SELECT count() FROM ${database}.ExceptionItemV3Local)`),
      ).toBe(EXCEPTION_ROWS);
      expect(traceIds).toHaveLength(3);
    });

    test("before it: a table's definition names the projections system.projections lists, where the server has it", async () => {
      for (const table of TABLES) {
        const both: {
          listed: Array<string> | null;
          fromDefinition: Array<string>;
        } = await projectionsBothWays(table);

        expect(both.fromDefinition).toContain(table.old.name);

        if (both.listed) {
          expect(both.fromDefinition).toEqual(both.listed);
        }
      }
    });

    test("before it: a read of only the columns each holds can read it, and the query log names it when it does", async () => {
      const traceById: Read = await traceByIdRead(true);
      const exceptionGroup: Read = await exceptionGroupRead(true);

      expect(traceById.projections).toEqual(["proj_trace_by_id"]);
      expect(traceById.rows).toHaveLength(SPANS_PER_TRACE);
      expect(exceptionGroup.projections).toEqual(["proj_exception_group"]);
      expect(exceptionGroup.rows).toHaveLength(SERVICES * FINGERPRINTS);
    });

    test.each(SPAN_READS)(
      "before it: the %s does not read proj_trace_by_id",
      async (name: ReadName) => {
        const read: Read = await run(name);

        expect(read.projections).not.toContain("proj_trace_by_id");
        expect(read.rows.length).toBeGreaterThan(0);

        before.set(name, read);
      },
    );

    test.each(EXCEPTION_READS)(
      "before it: the %s does not read proj_exception_group",
      async (name: ReadName) => {
        const read: Read = await run(name);

        expect(read.projections).not.toContain("proj_exception_group");
        expect(read.rows.length).toBeGreaterThan(0);

        before.set(name, read);
      },
    );

    test("before it: the reads find what they look for", () => {
      // A trace's six spans, counted too.
      expect(before.get("trace page list")!.rows).toHaveLength(SPANS_PER_TRACE);
      expect(
        Number(Object.values(before.get("trace page count")!.rows[0]!)[0]),
      ).toBe(SPANS_PER_TRACE);
      expect(before.get("spans of traces")!.rows).toHaveLength(
        SPANS_PER_TRACE * traceIds.length,
      );
      // The ten spans the service has, not the five it has not.
      expect(before.get("imported span check")!.rows).toHaveLength(10);
      expect(before.get("count per fingerprint")!.rows).toHaveLength(100);
    });

    test("before it: boot names each old projection as one its model does not declare", async () => {
      /*
       * Boot reads a table's projections from system.projections alone: on
       * ClickHouse 24.8, which has none, it names nothing.
       */
      expect(await bootWarnings()).toEqual(
        serverListsProjections
          ? [
              `Projection proj_trace_by_id on SpanItemV3Local is not declared by the model of SpanItemV3, yet ClickHouse still builds it on every insert and merge. If no data migration drops it, drop it with: ALTER TABLE \`${database}\`.\`SpanItemV3Local\` DROP PROJECTION \`proj_trace_by_id\``,
              `Projection proj_exception_group on ExceptionItemV3Local is not declared by the model of ExceptionItemV3, yet ClickHouse still builds it on every insert and merge. If no data migration drops it, drop it with: ALTER TABLE \`${database}\`.\`ExceptionItemV3Local\` DROP PROJECTION \`proj_exception_group\``,
            ]
          : [],
      );
    });

    test("the migration drops each projection from the table at once, and rewrites nothing", async () => {
      await new DropTraceByIdAndExceptionGroupProjections().migrate();

      expect(await projectionsOf(SPANS)).toEqual([
        "proj_agg_by_service",
        "proj_hist_by_minute_v2",
      ]);
      expect(await projectionsOf(EXCEPTIONS)).toEqual([]);

      for (const table of TABLES) {
        await waitFor(
          `the drop's mutation on ${table.localTable}`,
          async (): Promise<boolean> => {
            return (await pendingMutations(table)) === 0;
          },
        );

        // Gone from every part; the span table's other projections stay.
        expect(await builtProjections(table)).not.toContain(table.old.name);

        // Each part hard-linked into a copy without the projection's files.
        const mutated: Array<{ part: string; readRows: number }> =
          await mutatedPartReads(table);
        expect(mutated.length).toBe(partsBefore.get(table.localTable)!.length);
        for (const part of mutated) {
          expect(Number(part.readRows)).toBe(0);
        }

        // Every row is there, in as many parts.
        const parts: Array<Part> = await partsOf(table);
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

      expect(await builtProjections(SPANS)).toEqual([
        "proj_agg_by_service",
        "proj_hist_by_minute_v2",
      ]);
    });

    test("after it: a table's definition still names what system.projections lists, where the server has it", async () => {
      for (const table of TABLES) {
        const both: {
          listed: Array<string> | null;
          fromDefinition: Array<string>;
        } = await projectionsBothWays(table);

        expect(both.fromDefinition).not.toContain(table.old.name);

        if (both.listed) {
          expect(both.fromDefinition).toEqual(both.listed);
        }
      }
    });

    test("after it: the tables take less disk", async () => {
      for (const table of TABLES) {
        expect(await bytesOnDisk(table)).toBeLessThan(
          bytesBefore.get(table.localTable)!,
        );
      }
    });

    test.each([...SPAN_READS, ...EXCEPTION_READS])(
      "after it: the %s gives the same answer from the same rows",
      async (name: ReadName) => {
        const read: Read = await run(name);
        const earlier: Read = before.get(name)!;

        expect(sorted(read)).toEqual(sorted(earlier));
        expect(read.readRows).toBe(earlier.readRows);
        expect(read.projections).toEqual(earlier.projections);
      },
    );

    test("after it: a read of only those columns still answers, from the table", async () => {
      const traceById: Read = await traceByIdRead(false);
      const exceptionGroup: Read = await exceptionGroupRead(false);

      expect(traceById.projections).toEqual([]);
      expect(traceById.rows).toHaveLength(SPANS_PER_TRACE);
      expect(exceptionGroup.projections).toEqual([]);
      expect(exceptionGroup.rows).toHaveLength(SERVICES * FINGERPRINTS);
    });

    test("after it: boot names nothing, and adds nothing back", async () => {
      expect(await bootWarnings()).toEqual([]);
      expect(await projectionsOf(SPANS)).toEqual([
        "proj_agg_by_service",
        "proj_hist_by_minute_v2",
      ]);
      expect(await projectionsOf(EXCEPTIONS)).toEqual([]);
    });

    test("a second run, as on a fresh install, issues nothing - not even a mutation over every part", async () => {
      const mutations: Array<number> = await Promise.all(
        TABLES.map((table: TableUnderTest): Promise<number> => {
          return mutationCount(table);
        }),
      );

      await new DropTraceByIdAndExceptionGroupProjections().migrate();

      expect(
        await Promise.all(
          TABLES.map((table: TableUnderTest): Promise<number> => {
            return mutationCount(table);
          }),
        ),
      ).toEqual(mutations);
    });
  },
);

describe("DropTraceByIdAndExceptionGroupProjectionsClickhouse needs its server in CI", () => {
  test("TEST_CLICKHOUSE_URL is set wherever CI runs this suite", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
