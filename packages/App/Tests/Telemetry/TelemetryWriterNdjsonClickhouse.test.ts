import fs from "fs";
import path from "path";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import ExceptionInstance from "Common/Models/AnalyticsModels/ExceptionInstance";
import Log from "Common/Models/AnalyticsModels/Log";
import Metric from "Common/Models/AnalyticsModels/Metric";
import Span from "Common/Models/AnalyticsModels/Span";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import AnalyticsDatabaseService from "Common/Server/Services/AnalyticsDatabaseService";
import { JsonEachRowLines } from "Common/Server/Utils/AnalyticsDatabase/JsonEachRowBody";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import {
  FanInInsertTarget,
  FanInSubmitResult,
  TelemetryFanInWriter,
} from "Common/Server/Utils/Telemetry/TelemetryFanInWriter";
import {
  TELEMETRY_WRITER_NDJSON_CONTENT_TYPE,
  WriterPostResult,
  WriterSendArgs,
  createTelemetryWriterTransport,
} from "Common/Server/Utils/Telemetry/TelemetryWriterClient";
import {
  WriterInsertDeps,
  WriterInsertOutcome,
  WriterSubmitOptions,
  createTableTargetResolver,
  handleParsedWriterInsert,
  handleWriterInsert,
  parseWriterNdjsonInsertRequest,
} from "Common/Server/Utils/Telemetry/TelemetryWriterServer";
import { JSONObject } from "Common/Types/JSON";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  test,
} from "@jest/globals";

/*
 * ------------------------------------------------------------------
 * THE ROWS CLICKHOUSE STORES, POSTED TO THE WRITER AS NDJSON (#12220).
 *
 * A worker posts its rows to the telemetry-writer tier, which inserts them
 * into ClickHouse. It posted them as a JSON envelope, which the writer
 * parsed into objects and wrote again as JSONEachRow; it now posts them as
 * NDJSON - those JSONEachRow lines - which the writer passes on unread.
 * Here the rows ingest builds for every OTLP shape - logs, spans, metric
 * points and exceptions, the expected rows of IngestRowsByteForByte - go
 * the whole way both ways - the worker's transport, the writer's route
 * handling, its fan-in writer, AnalyticsDatabaseService - into twin tables
 * of a real ClickHouse, and what it then holds is read back as JSONEachRow
 * and compared byte for byte.
 *
 * And ClickHouse refuses a whole insert for one row it cannot read: rows
 * merged from three workers, one of them with such a row, are stored but
 * for that worker's, which alone is refused.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18125:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18125 \
 *     npx jest Tests/Telemetry/TelemetryWriterNdjsonClickhouse.test.ts
 *
 * The App Test workflow provides the server.
 * ------------------------------------------------------------------
 */

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(120000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `writer_ndjson_test_${process.pid}_${Date.now()}`;

const GOLDEN_DIR: string = path.join(
  __dirname,
  "Fixtures",
  "IngestRowsByteForByte",
);

// The rows of every table in the golden files, by table name.
function goldenRows(): Map<string, Array<JSONObject>> {
  const byTable: Map<string, Array<JSONObject>> = new Map();

  for (const file of fs.readdirSync(GOLDEN_DIR)) {
    let table: string | null = null;

    for (const line of fs
      .readFileSync(path.join(GOLDEN_DIR, file), "utf-8")
      .split("\n")) {
      const header: RegExpMatchArray | null = line.match(/^# (\S+) \(/);

      if (header) {
        table = header[1]!;
        continue;
      }

      if (line && table) {
        const rows: Array<JSONObject> = byTable.get(table) || [];
        rows.push(JSON.parse(line) as JSONObject);
        byTable.set(table, rows);
      }
    }
  }

  return byTable;
}

const TABLES: Array<{
  table: string;
  modelType: { new (): AnalyticsBaseModel };
}> = [
  { table: "LogItemV3", modelType: Log },
  { table: "SpanItemV3", modelType: Span },
  { table: "MetricItemV3", modelType: Metric },
  { table: "ExceptionItemV3", modelType: ExceptionInstance },
];

const ENV_KEYS: Array<string> = [
  "TELEMETRY_WRITER_URL",
  "TELEMETRY_WRITER_NDJSON",
  "TELEMETRY_WRITER_MAX_BODY_BYTES",
];

integration(
  "rows posted to the telemetry writer as NDJSON are stored as the envelope's were, byte for byte",
  () => {
    let clickhouse: ClickhouseDatabase;
    let client: ClickhouseClient;
    const savedEnv: Record<string, string | undefined> = {};

    async function createTable(
      modelType: { new (): AnalyticsBaseModel },
      tableName: string,
    ): Promise<void> {
      const model: AnalyticsBaseModel = new modelType();
      const generator: StatementGenerator<AnalyticsBaseModel> =
        new StatementGenerator<AnalyticsBaseModel>({
          modelType: modelType,
          database: clickhouse,
        });
      const columns: Statement = generator.toColumnsCreateStatement(
        model.tableColumns,
      );

      await client.command({
        query: `CREATE TABLE ${database}.${tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
        query_params: columns.query_params,
      });
    }

    // A service inserting into `tableName`, through this ClickHouse.
    function serviceFor(
      modelType: { new (): AnalyticsBaseModel },
      tableName: string,
    ): AnalyticsDatabaseService<AnalyticsBaseModel> {
      const service: AnalyticsDatabaseService<AnalyticsBaseModel> =
        new AnalyticsDatabaseService<AnalyticsBaseModel>({
          modelType: modelType,
          database: clickhouse,
          ingestDatabase: clickhouse,
        });

      (service.model as unknown as { tableName: string }).tableName = tableName;

      return service;
    }

    // What a table holds, as ClickHouse writes it out: JSONEachRow by _id.
    async function stored(tableName: string): Promise<string> {
      const result: { text: () => Promise<string> } = (await client.query({
        query: `SELECT * FROM ${database}.${tableName} ORDER BY _id`,
        format: "JSONEachRow",
      })) as unknown as { text: () => Promise<string> };

      return await result.text();
    }

    /*
     * The telemetry-writer tier, as its route serves a post - NDJSON's first
     * line read and its lines passed on, or the envelope parsed - into a
     * fan-in writer of its own, inserting into `targets`.
     */
    function writerTier(
      targets: Array<FanInInsertTarget>,
      maxBatchRows: number,
    ): {
      send: (args: WriterSendArgs) => Promise<WriterPostResult>;
      contentTypes: Array<string>;
    } {
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter({
        maxBatchRows,
        maxWaitMs: 60_000,
        maxConcurrentInserts: 4,
        maxPendingRows: 100_000,
        retryMaxAttempts: 1,
        retryBaseDelayMs: 1,
        retryMaxDelayMs: 1,
        isShuttingDown: (): boolean => {
          return false;
        },
      });
      const deps: WriterInsertDeps = {
        resolveTarget: createTableTargetResolver(targets),
        forwardingEnabled: false,
        // Waits for ClickHouse's flush, so a refused row fails here.
        waitForAsyncInsert: true,
        submit: (
          target: FanInInsertTarget,
          rows: Array<JSONObject>,
          options: WriterSubmitOptions,
        ): Promise<FanInSubmitResult> => {
          return writer.submit(target, rows, options);
        },
        submitLines: (
          target: FanInInsertTarget,
          lines: JsonEachRowLines,
          options: WriterSubmitOptions,
        ): Promise<FanInSubmitResult> => {
          return writer.submitLines(target, lines, options);
        },
      };
      const contentTypes: Array<string> = [];

      const send: (args: WriterSendArgs) => Promise<WriterPostResult> = async (
        args: WriterSendArgs,
      ): Promise<WriterPostResult> => {
        contentTypes.push(args.contentType);

        const outcome: WriterInsertOutcome =
          args.contentType === TELEMETRY_WRITER_NDJSON_CONTENT_TYPE
            ? await handleParsedWriterInsert(
                parseWriterNdjsonInsertRequest(args.body),
                deps,
              )
            : await handleWriterInsert(
                JSON.parse(args.body.toString("utf8")),
                deps,
              );

        return {
          statusCode: outcome.statusCode,
          errorMessage: outcome.body["message"] as string | undefined,
        };
      };

      return { send, contentTypes };
    }

    // A worker's transport posting `rows` for `tableName`, in groups of `perGroup`.
    async function postAsWorkers(
      send: (args: WriterSendArgs) => Promise<WriterPostResult>,
      tableName: string,
      rows: Array<JSONObject>,
      perGroup: number,
    ): Promise<Array<PromiseSettledResult<void>>> {
      const posts: Array<Promise<void>> = [];

      for (let start: number = 0; start < rows.length; start += perGroup) {
        posts.push(
          createTelemetryWriterTransport(undefined, { send })(
            {
              model: { tableName },
              insertJsonRows: async (): Promise<void> => {
                throw new Error("a worker's transport never inserts directly");
              },
            },
            rows.slice(start, start + perGroup),
            {
              dedupToken: `worker-${start}:${tableName}:0`,
              clickhouseSettings: undefined,
            },
          ),
        );
      }

      return await Promise.allSettled(posts);
    }

    beforeAll(async (): Promise<void> => {
      for (const key of ENV_KEYS) {
        savedEnv[key] = process.env[key];
        delete process.env[key];
      }
      process.env["TELEMETRY_WRITER_URL"] = "http://telemetry-writer:3002";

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
        // As the App's pools send them.
        compression: { request: true, response: true },
      };

      clickhouse = new ClickhouseDatabase(options);
      client = await clickhouse.connect(options);

      for (const entry of TABLES) {
        await createTable(entry.modelType, entry.table);
        await createTable(entry.modelType, `${entry.table}_byEnvelope`);
      }

      await createTable(Log, "LogItemV3_oneRowRefused");
    });

    afterEach(() => {
      delete process.env["TELEMETRY_WRITER_NDJSON"];
    });

    afterAll(async (): Promise<void> => {
      if (client) {
        await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
      }

      if (clickhouse) {
        await clickhouse.disconnect();
      }

      for (const key of ENV_KEYS) {
        if (savedEnv[key] === undefined) {
          delete process.env[key];
        } else {
          process.env[key] = savedEnv[key];
        }
      }
    });

    test.each(
      TABLES.map((entry: (typeof TABLES)[number]) => {
        return [entry.table, entry] as [string, (typeof TABLES)[number]];
      }),
    )(
      "%s",
      async (_table: string, entry: (typeof TABLES)[number]): Promise<void> => {
        const rows: Array<JSONObject> | undefined = goldenRows().get(
          entry.table,
        );

        expect(rows?.length || 0).toBeGreaterThan(0);

        // Before: the envelope, parsed on the writer and written again.
        process.env["TELEMETRY_WRITER_NDJSON"] = "false";
        const envelope: ReturnType<typeof writerTier> = writerTier(
          [serviceFor(entry.modelType, `${entry.table}_byEnvelope`)],
          rows!.length,
        );
        const before: Array<PromiseSettledResult<void>> = await postAsWorkers(
          envelope.send,
          `${entry.table}_byEnvelope`,
          rows!,
          5,
        );

        // Now: NDJSON, its lines passed on as they came.
        delete process.env["TELEMETRY_WRITER_NDJSON"];
        const ndjson: ReturnType<typeof writerTier> = writerTier(
          [serviceFor(entry.modelType, entry.table)],
          rows!.length,
        );
        const after: Array<PromiseSettledResult<void>> = await postAsWorkers(
          ndjson.send,
          entry.table,
          rows!,
          5,
        );

        for (const settled of [...before, ...after]) {
          expect(settled.status).toBe("fulfilled");
        }
        expect(new Set(envelope.contentTypes)).toEqual(
          new Set(["application/json"]),
        );
        expect(new Set(ndjson.contentTypes)).toEqual(
          new Set(["application/x-ndjson"]),
        );

        const byNdjson: string = await stored(entry.table);
        const byEnvelope: string = await stored(`${entry.table}_byEnvelope`);

        expect(byNdjson.split("\n").filter(Boolean)).toHaveLength(rows!.length);
        expect(byNdjson).toBe(byEnvelope);
      },
    );

    test("one worker's row ClickHouse cannot read: its rows alone are refused, the others' stored", async () => {
      const rows: Array<JSONObject> = goldenRows()
        .get("LogItemV3")!
        .slice(0, 9);
      const unreadable: Array<JSONObject> = rows.map(
        (row: JSONObject, index: number) => {
          // The second worker's last row: a time no DateTime64 is.
          return index === 5 ? { ...row, time: "not a time at all" } : row;
        },
      );

      const ndjson: ReturnType<typeof writerTier> = writerTier(
        [serviceFor(Log, "LogItemV3_oneRowRefused")],
        9,
      );
      const settled: Array<PromiseSettledResult<void>> = await postAsWorkers(
        ndjson.send,
        "LogItemV3_oneRowRefused",
        unreadable,
        3,
      );

      expect(
        settled.map((result: PromiseSettledResult<void>) => {
          return result.status;
        }),
      ).toEqual(["fulfilled", "rejected", "fulfilled"]);

      const refusal: string = String(
        (settled[1] as PromiseRejectedResult).reason?.message,
      );
      expect(refusal).toContain("returned status 500");

      // The first and third workers' rows, as the envelope would have stored them.
      const kept: Array<string> = (await stored("LogItemV3_oneRowRefused"))
        .split("\n")
        .filter(Boolean);
      const keptIds: Array<string> = kept.map((line: string) => {
        return (JSON.parse(line) as JSONObject)["_id"] as string;
      });

      expect(keptIds.sort()).toEqual(
        [...rows.slice(0, 3), ...rows.slice(6, 9)]
          .map((row: JSONObject) => {
            return row["_id"] as string;
          })
          .sort(),
      );
    });
  },
);

describe("TelemetryWriterNdjsonClickhouse needs its server in CI", () => {
  test("TEST_CLICKHOUSE_URL is set wherever CI runs this suite", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
