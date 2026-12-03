import {
  setTimeout as nodeSetTimeout,
  clearTimeout as nodeClearTimeout,
} from "timers";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import AnalyticsBaseModel from "../../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Log from "../../../../Models/AnalyticsModels/Log";
import Span from "../../../../Models/AnalyticsModels/Span";
import { ClickHouseClientConfigOptions } from "../../../../Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "../../../../Server/Infrastructure/ClickhouseDatabase";
import LogAggregationService from "../../../../Server/Services/LogAggregationService";
import LogService from "../../../../Server/Services/LogService";
import SpanService from "../../../../Server/Services/SpanService";
import TraceAggregationService from "../../../../Server/Services/TraceAggregationService";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "../../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import QueryTooLargeException, {
  QueryReadLimit,
} from "../../../../Types/Exception/QueryTooLargeException";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import { NO_BREAK_SPACE } from "../../../../Types/NoBreakSpaces";

/*
 * READS AND THEIR SIZE BOUNDS, IN A REAL CLICKHOUSE (issue #12263).
 *
 * Under read_overflow_mode 'throw', ClickHouse checks max_rows_to_read
 * against every row of the ranges a read opens, and max_bytes_to_read and
 * max_result_rows against what it reads and returns. So a guardrail tier's
 * row cap refused the reads that walk the sort key newest-first and stop at
 * their LIMIT - the Traces explorer's facet sample, the Logs export - as soon
 * as the window held more rows than the cap, however few they read. Those
 * reads now carry no row cap (stopsAtLimit), and keep the tier's byte and
 * result caps.
 *
 * And a read ClickHouse refuses for its size reached the API as the raw
 * ClickHouseError, answered with a 500 that explains nothing. executeQuery
 * now rethrows it as a QueryTooLargeException: 400, with what was too big
 * and what to change.
 *
 * The tiers' caps are lowered through their environment variables, so a
 * window of 120,000 spans and 120,000 log lines holds more rows than the
 * cap (50,000) while a sample of the newest reads a few granules of it.
 *
 * Opt in against a local ClickHouse server, for example
 *   docker run --rm -p 127.0.0.1:8193:8123 -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:26.7
 * then TEST_CLICKHOUSE_URL=http://default:test@localhost:8193 npx jest <this file>.
 * The suite creates and removes only its own uniquely named database.
 */
const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(240000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `read_limits_${process.pid}_${Date.now()}`;

const PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012263",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012264",
);
const CHECKOUT: string = "0192f1a0-0000-7000-8000-00000001226a";

// Rows of the project in the window: more than the lowered cap.
const ROWS_IN_WINDOW: number = 120000;
// One row every 50 ms: the window is 100 minutes long.
const ROW_SPACING_IN_MS: number = 50;
const ROW_CAP: number = 50000;
const SAMPLE_SIZE: number = 1000;

const NOW: Date = new Date(Math.floor(Date.now() / 1000) * 1000);
const WINDOW_START: Date = new Date(
  NOW.getTime() - ROWS_IN_WINDOW * ROW_SPACING_IN_MS - 60 * 1000,
);

const ENV_KEYS: Array<string> = [
  "CLICKHOUSE_INTERACTIVE_MAX_ROWS_TO_READ",
  "CLICKHOUSE_INTERACTIVE_MAX_BYTES_TO_READ",
  "CLICKHOUSE_INTERACTIVE_MAX_RESULT_ROWS",
  "CLICKHOUSE_EXPORT_MAX_ROWS_TO_READ",
  "CLICKHOUSE_READ_MAX_ROWS_TO_READ",
];

type WiredService = {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
};

function at(time: Date): string {
  return time.toISOString().replace("T", " ").replace("Z", "");
}

async function createTable(
  client: ClickhouseClient,
  clickhouse: ClickhouseDatabase,
  modelType: { new (): AnalyticsBaseModel },
): Promise<void> {
  const model: AnalyticsBaseModel = new modelType();
  const columns: Statement = new StatementGenerator<AnalyticsBaseModel>({
    modelType,
    database: clickhouse,
  }).toColumnsCreateStatement(model.tableColumns);

  await client.command({
    query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")})`,
    query_params: columns.query_params,
  });
}

/*
 * What a read is refused with, or a failure of the test when it is not
 * refused.
 */
async function refusalOf(read: () => Promise<unknown>): Promise<unknown> {
  try {
    await read();
  } catch (error) {
    return error;
  }

  throw new Error("Expected ClickHouse to refuse the read, and it answered.");
}

function expectRefused(
  error: unknown,
  limit: QueryReadLimit,
  message: string,
): void {
  expect(error).toBeInstanceOf(QueryTooLargeException);
  expect((error as QueryTooLargeException).code).toBe(400);
  expect((error as QueryTooLargeException).limit).toBe(limit);
  expect((error as QueryTooLargeException).message).toBe(message);
}

const ROWS_REFUSAL: string = `This query would read more than 50,000 rows, more than one query may read. Try a shorter time range or more specific filters.`;

integration("reads and their size bounds, in a real ClickHouse", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  const saved: Array<{ service: WiredService; was: WiredService }> = [];
  const savedEnv: Record<string, string | undefined> = {};

  // The rows the last read of this database that finished read.
  async function rowsReadByLastRead(textPart: string): Promise<number> {
    await client.command({ query: "SYSTEM FLUSH LOGS" });

    const result: { json: () => Promise<unknown> } = await client.query({
      query: `SELECT read_rows FROM system.query_log WHERE type = 'QueryFinish' AND current_database = {database:String} AND position(query, {textPart:String}) > 0 AND position(query, 'system.query_log') = 0 ORDER BY event_time_microseconds DESC LIMIT 1`,
      query_params: { database, textPart },
      format: "JSON",
    });
    const data: Array<JSONObject> = (
      (await result.json()) as { data: Array<JSONObject> }
    ).data;

    expect(data).toHaveLength(1);

    return Number(data[0]!["read_rows"]);
  }

  beforeAll(async (): Promise<void> => {
    // The real ClickHouse HTTP client needs Node timers with unref().
    jest.spyOn(globalThis, "setTimeout").mockImplementation(nodeSetTimeout);
    jest.spyOn(globalThis, "clearTimeout").mockImplementation(nodeClearTimeout);

    for (const key of ENV_KEYS) {
      savedEnv[key] = process.env[key];
      delete process.env[key];
    }

    const url: URL = new URL(endpoint!);

    if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
      throw new Error(
        "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
      );
    }

    const options: ClickHouseClientConfigOptions = {
      url: `${url.protocol}//${url.host}`,
      username:
        decodeURIComponent(url.username) ||
        process.env["CLICKHOUSE_USER"] ||
        "default",
      password: url.username
        ? decodeURIComponent(url.password)
        : process.env["CLICKHOUSE_PASSWORD"] || "",
      request_timeout: 120000,
    };
    const admin: ClickhouseDatabase = new ClickhouseDatabase(options);
    const adminClient: ClickhouseClient = await admin.connect(options);

    await adminClient.command({ query: `CREATE DATABASE ${database}` });
    await adminClient.close();

    const testOptions: ClickHouseClientConfigOptions = { ...options, database };

    clickhouse = new ClickhouseDatabase(testOptions);
    client = await clickhouse.connect(testOptions);
    await createTable(client, clickhouse, Span);
    await createTable(client, clickhouse, Log);

    for (const service of [
      LogService,
      SpanService,
    ] as unknown as Array<WiredService>) {
      saved.push({
        service,
        was: {
          database: service.database,
          databaseClient: service.databaseClient,
        },
      });
      service.database = clickhouse;
      service.databaseClient = client;
    }

    /*
     * One row every 50 ms up to now, newest first by number: every other
     * span a server's, every tenth an error. A few rows of another project,
     * which no read here may count.
     */
    for (const [projectId, rows] of [
      [PROJECT_ID, ROWS_IN_WINDOW],
      [OTHER_PROJECT_ID, 100],
    ] as Array<[ObjectID, number]>) {
      await client.command({
        query: `INSERT INTO ${database}.${new Span().tableName} (_id, projectId, primaryEntityId, primaryEntityType, startTime, endTime, traceId, spanId, name, kind, statusCode, isRootSpan, retentionDate) SELECT toString(generateUUIDv4()), {projectId:String}, {service:String}, 'OpenTelemetry', toDateTime64({now:String}, 9) - toIntervalMillisecond(number * ${ROW_SPACING_IN_MS}), toDateTime64({now:String}, 9) - toIntervalMillisecond(number * ${ROW_SPACING_IN_MS}), concat('trace', toString(number)), concat('span', toString(number)), 'GET /cart', if(number % 2 = 0, 'SPAN_KIND_SERVER', 'SPAN_KIND_CLIENT'), if(number % 10 = 0, 2, 0), 1, now() + INTERVAL 30 DAY FROM numbers({rows:UInt32})`,
        query_params: {
          projectId: projectId.toString(),
          service: CHECKOUT,
          now: at(NOW),
          rows,
        },
      });
      await client.command({
        query: `INSERT INTO ${database}.${new Log().tableName} (_id, projectId, primaryEntityId, primaryEntityType, time, timeUnixNano, severityText, severityNumber, body, retentionDate) SELECT toString(generateUUIDv4()), {projectId:String}, {service:String}, 'OpenTelemetry', toDateTime64({now:String}, 9) - toIntervalMillisecond(number * ${ROW_SPACING_IN_MS}), 0, 'Info', 9, concat('Handled request ', toString(number)), now() + INTERVAL 30 DAY FROM numbers({rows:UInt32})`,
        query_params: {
          projectId: projectId.toString(),
          service: CHECKOUT,
          now: at(NOW),
          rows,
        },
      });
    }
  });

  afterEach(() => {
    for (const key of ENV_KEYS) {
      delete process.env[key];
    }
  });

  afterAll(async (): Promise<void> => {
    for (const key of ENV_KEYS) {
      if (savedEnv[key] === undefined) {
        delete process.env[key];
      } else {
        process.env[key] = savedEnv[key];
      }
    }

    for (const entry of saved) {
      entry.service.database = entry.was.database;
      entry.service.databaseClient = entry.was.databaseClient;
    }

    if (client) {
      try {
        await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
      } finally {
        await client.close();
      }
    }

    jest.restoreAllMocks();
  });

  test("the fixture: the window holds more of the project's rows than the cap", async () => {
    const result: { json: () => Promise<unknown> } = await client.query({
      query: `SELECT (SELECT count() FROM ${database}.${new Span().tableName} WHERE projectId = {projectId:String}) AS spans, (SELECT count() FROM ${database}.${new Log().tableName} WHERE projectId = {projectId:String}) AS logs`,
      query_params: { projectId: PROJECT_ID.toString() },
      format: "JSON",
    });
    const row: JSONObject = (
      (await result.json()) as { data: Array<JSONObject> }
    ).data[0]!;

    expect(Number(row["spans"])).toBe(ROWS_IN_WINDOW);
    expect(Number(row["logs"])).toBe(ROWS_IN_WINDOW);
    expect(ROWS_IN_WINDOW).toBeGreaterThan(ROW_CAP);
  });

  describe("a read that stops at its LIMIT, under a tier whose row cap the window passes", () => {
    test("the Traces facet sample answers with its newest spans, having read a few granules", async () => {
      process.env["CLICKHOUSE_INTERACTIVE_MAX_ROWS_TO_READ"] = String(ROW_CAP);

      const facets: Record<
        string,
        Array<{ value: string; count: number }>
      > = await TraceAggregationService.getFacetValuesFromSample({
        projectId: PROJECT_ID,
        startTime: WINDOW_START,
        endTime: NOW,
        facetKeys: ["kind", "statusCode"],
        sampleSize: SAMPLE_SIZE,
      });

      // The newest 1,000 spans: half a server's, a tenth of them errors.
      expect(
        facets["kind"]!.map((facet: { value: string; count: number }) => {
          return [facet.value, facet.count];
        }),
      ).toEqual(
        expect.arrayContaining([
          ["SPAN_KIND_SERVER", SAMPLE_SIZE / 2],
          ["SPAN_KIND_CLIENT", SAMPLE_SIZE / 2],
        ]),
      );
      expect(
        facets["statusCode"]!.map((facet: { value: string; count: number }) => {
          return [facet.value, facet.count];
        }),
      ).toEqual(
        expect.arrayContaining([
          ["0", (SAMPLE_SIZE * 9) / 10],
          ["2", SAMPLE_SIZE / 10],
        ]),
      );

      const read: number = await rowsReadByLastRead(
        "ORDER BY startTime DESC LIMIT",
      );

      expect(read).toBeLessThan(ROW_CAP);
      expect(read).toBeLessThan(ROWS_IN_WINDOW / 3);
    });

    test("the same read with the tier's row cap was refused, though it reads as few rows", async () => {
      let sample: Statement | null = null;
      const original: typeof SpanService.executeQuery =
        SpanService.executeQuery.bind(SpanService);

      jest
        .spyOn(SpanService, "executeQuery")
        .mockImplementationOnce(
          async (statement: Statement | string): Promise<never> => {
            sample = statement as Statement;
            return (await original(statement)) as never;
          },
        );

      await TraceAggregationService.getFacetValuesFromSample({
        projectId: PROJECT_ID,
        startTime: WINDOW_START,
        endTime: NOW,
        facetKeys: ["kind"],
        sampleSize: SAMPLE_SIZE,
      });

      expect(sample).not.toBeNull();
      expect(sample!.query).not.toContain("max_rows_to_read");

      // What it carried before: the interactive tier's row cap, lowered.
      expectRefused(
        await refusalOf(() => {
          return SpanService.executeQuery(sample!, {
            clickhouseSettings: { max_rows_to_read: String(ROW_CAP) },
          });
        }),
        QueryReadLimit.Rows,
        ROWS_REFUSAL,
      );
    });

    test("the Logs export answers with its newest lines under the export tier", async () => {
      process.env["CLICKHOUSE_EXPORT_MAX_ROWS_TO_READ"] = String(ROW_CAP);

      const lines: Array<JSONObject> =
        await LogAggregationService.getExportLogs({
          projectId: PROJECT_ID,
          startTime: WINDOW_START,
          endTime: NOW,
          limit: 500,
        });

      expect(lines).toHaveLength(500);
      expect(lines[0]!["body"]).toBe("Handled request 0");
      expect(lines[499]!["body"]).toBe("Handled request 499");

      expect(await rowsReadByLastRead("ORDER BY time DESC LIMIT")).toBeLessThan(
        ROW_CAP,
      );
    });

    test("the tier's byte cap still bounds it, checked against the bytes it reads", async () => {
      process.env["CLICKHOUSE_INTERACTIVE_MAX_BYTES_TO_READ"] = "20000";

      expectRefused(
        await refusalOf(() => {
          return TraceAggregationService.getFacetValuesFromSample({
            projectId: PROJECT_ID,
            startTime: WINDOW_START,
            endTime: NOW,
            facetKeys: ["kind"],
            sampleSize: SAMPLE_SIZE,
          });
        }),
        QueryReadLimit.Bytes,
        `This query would read more than 19.5${NO_BREAK_SPACE}KiB of data, more than one query may read. Try a shorter time range or more specific filters.`,
      );
    });

    test("and its result cap: an answer longer than it is refused", async () => {
      process.env["CLICKHOUSE_INTERACTIVE_MAX_RESULT_ROWS"] = "100";

      expectRefused(
        await refusalOf(() => {
          return TraceAggregationService.getFacetValuesFromSample({
            projectId: PROJECT_ID,
            startTime: WINDOW_START,
            endTime: NOW,
            facetKeys: ["kind"],
            sampleSize: SAMPLE_SIZE,
          });
        }),
        QueryReadLimit.Result,
        "This query's answer is larger than one query may return. Ask for fewer rows, or try a shorter time range or more specific filters.",
      );
    });
  });

  describe("a read of the whole window keeps the row cap", () => {
    test("a facet's counts are refused under the cap, in words, where they answer without it", async () => {
      const request: {
        projectId: ObjectID;
        startTime: Date;
        endTime: Date;
        facetKey: string;
      } = {
        projectId: PROJECT_ID,
        startTime: WINDOW_START,
        endTime: NOW,
        facetKey: "kind",
      };

      expect(
        (await TraceAggregationService.getFacetValues(request)).map(
          (facet: { value: string; count: number }) => {
            return [facet.value, facet.count];
          },
        ),
      ).toEqual(
        expect.arrayContaining([
          ["SPAN_KIND_SERVER", ROWS_IN_WINDOW / 2],
          ["SPAN_KIND_CLIENT", ROWS_IN_WINDOW / 2],
        ]),
      );
      expect(await rowsReadByLastRead("GROUP BY val")).toBe(ROWS_IN_WINDOW);

      process.env["CLICKHOUSE_INTERACTIVE_MAX_ROWS_TO_READ"] = String(ROW_CAP);

      expectRefused(
        await refusalOf(() => {
          return TraceAggregationService.getFacetValues(request);
        }),
        QueryReadLimit.Rows,
        ROWS_REFUSAL,
      );
    });
  });

  /*
   * Why the generic find, count and aggregate statements carry no tier: a
   * list of the newest spans is the same read in order, and a row cap
   * refuses it once the window holds more rows than the cap. The operator's
   * CLICKHOUSE_READ_MAX_ROWS_TO_READ floor reaches it, so that floor does.
   */
  describe("the generic find of the newest spans", () => {
    const find: () => Promise<Array<Span>> = (): Promise<Array<Span>> => {
      return SpanService.findBy({
        query: { projectId: PROJECT_ID },
        select: { traceId: true, startTime: true },
        sort: { startTime: SortOrder.Descending },
        skip: 0,
        limit: 10,
        props: { isRoot: true },
      });
    };

    test("answers a page of a window that holds more rows than any cap here", async () => {
      const spans: Array<Span> = await find();

      expect(
        spans.map((span: Span) => {
          return span.traceId;
        }),
      ).toEqual(
        Array.from({ length: 10 }, (_: unknown, index: number) => {
          return `trace${index}`;
        }),
      );
    });

    test("is refused, in words, under a row cap that the window passes", async () => {
      process.env["CLICKHOUSE_READ_MAX_ROWS_TO_READ"] = String(ROW_CAP);

      expectRefused(await refusalOf(find), QueryReadLimit.Rows, ROWS_REFUSAL);
    });
  });
});
