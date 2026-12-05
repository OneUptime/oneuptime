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
import JsonCompactEachRowBody, {
  InsertLines,
  JsonCompactEachRowLines,
} from "Common/Server/Utils/AnalyticsDatabase/JsonCompactEachRowBody";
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
 * A worker posts them with their columns named once, too (#12225): under a
 * line naming every column of the model, then each row as an array, which
 * the writer inserts as JSONCompactEachRowWithNames. What ClickHouse holds
 * is again what the envelope stored, byte for byte - also when workers of
 * three releases post into one batch: JSONEachRow lines, and rows under
 * two names lines.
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
  "CLICKHOUSE_INSERT_JSON_COMPACT",
];

// How a post's rows were written: the envelope's JSON, or NDJSON's format.
function formatOf(args: WriterSendArgs): string {
  if (args.contentType !== TELEMETRY_WRITER_NDJSON_CONTENT_TYPE) {
    return "envelope";
  }

  const firstLine: string = args.body
    .subarray(0, args.body.indexOf(0x0a))
    .toString("utf8");

  return ((JSON.parse(firstLine) as JSONObject)["format"] ||
    "JSONEachRow") as string;
}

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

    /*
     * What a table holds, as ClickHouse writes it out: its JSONEachRow lines,
     * sorted. Rows of different golden files share _ids, so ORDER BY _id
     * alone leaves their order to how the rows were split into inserts.
     */
    async function stored(tableName: string): Promise<string> {
      const result: { text: () => Promise<string> } = (await client.query({
        query: `SELECT * FROM ${database}.${tableName} ORDER BY _id`,
        format: "JSONEachRow",
      })) as unknown as { text: () => Promise<string> };

      return (await result.text())
        .split("\n")
        .filter(Boolean)
        .sort()
        .join("\n");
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
      formats: Array<string>;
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
          lines: InsertLines,
          options: WriterSubmitOptions,
        ): Promise<FanInSubmitResult> => {
          return writer.submitLines(target, lines, options);
        },
      };
      const contentTypes: Array<string> = [];
      const formats: Array<string> = [];

      const send: (args: WriterSendArgs) => Promise<WriterPostResult> = async (
        args: WriterSendArgs,
      ): Promise<WriterPostResult> => {
        contentTypes.push(args.contentType);
        formats.push(formatOf(args));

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

      return { send, contentTypes, formats };
    }

    /*
     * The target a worker's transport is handed for `tableName`: one that
     * cannot write rows with their columns named once, as before #12225, or
     * one that writes them under `names`.
     */
    function workerTarget(
      tableName: string,
      names?: Array<string>,
    ): FanInInsertTarget {
      return {
        model: { tableName },
        insertJsonRows: async (): Promise<void> => {
          throw new Error("a worker's transport never inserts directly");
        },
        ...(names
          ? {
              encodeJsonCompactLines: (
                rows: ReadonlyArray<JSONObject>,
              ): JsonCompactEachRowLines | null => {
                return JsonCompactEachRowBody.encodeUnderNames(
                  rows,
                  names,
                  (): boolean => {
                    return true;
                  },
                );
              },
            }
          : {}),
      };
    }

    // A worker's transport posting `rows` for `tableName`, in groups of `perGroup`.
    async function postAsWorkers(
      send: (args: WriterSendArgs) => Promise<WriterPostResult>,
      tableName: string,
      rows: Array<JSONObject>,
      perGroup: number,
      target: FanInInsertTarget = workerTarget(tableName),
      worker: string = "worker",
    ): Promise<Array<PromiseSettledResult<void>>> {
      const posts: Array<Promise<void>> = [];

      for (let start: number = 0; start < rows.length; start += perGroup) {
        posts.push(
          createTelemetryWriterTransport(undefined, { send })(
            target,
            rows.slice(start, start + perGroup),
            {
              dedupToken: `${worker}-${start}:${tableName}:0`,
              clickhouseSettings: undefined,
            },
          ),
        );
      }

      return await Promise.allSettled(posts);
    }

    function modelColumns(modelType: {
      new (): AnalyticsBaseModel;
    }): Array<string> {
      return new modelType().tableColumns.map(
        (column: { key: string }): string => {
          return column.key;
        },
      );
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
        await createTable(entry.modelType, `${entry.table}_byCompact`);
      }

      await createTable(Log, "LogItemV3_oneRowRefused");
      await createTable(Log, "LogItemV3_oneCompactRowRefused");
      await createTable(Log, "LogItemV3_threeReleases");
      await createTable(Log, "LogItemV3_threeReleasesByEnvelope");
    });

    afterEach(() => {
      delete process.env["TELEMETRY_WRITER_NDJSON"];
      jest.restoreAllMocks();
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

        /*
         * And with their columns named once (#12225): the worker's target is
         * the service, as in a worker, which names every column of the model.
         */
        const compactService: AnalyticsDatabaseService<AnalyticsBaseModel> =
          serviceFor(entry.modelType, `${entry.table}_byCompact`);
        const compact: ReturnType<typeof writerTier> = writerTier(
          [compactService],
          rows!.length,
        );
        const named: Array<PromiseSettledResult<void>> = await postAsWorkers(
          compact.send,
          `${entry.table}_byCompact`,
          rows!,
          5,
          compactService as unknown as FanInInsertTarget,
        );

        for (const settled of [...before, ...after, ...named]) {
          expect(settled.status).toBe("fulfilled");
        }
        expect(new Set(envelope.contentTypes)).toEqual(
          new Set(["application/json"]),
        );
        expect(new Set(ndjson.formats)).toEqual(new Set(["JSONEachRow"]));
        expect(new Set(compact.formats)).toEqual(
          new Set(["JSONCompactEachRowWithNames"]),
        );

        const byNdjson: string = await stored(entry.table);
        const byEnvelope: string = await stored(`${entry.table}_byEnvelope`);
        const byCompact: string = await stored(`${entry.table}_byCompact`);

        expect(byNdjson.split("\n").filter(Boolean)).toHaveLength(rows!.length);
        expect(byNdjson).toBe(byEnvelope);
        expect(byCompact).toBe(byEnvelope);
      },
    );

    test("workers of three releases post into one batch - JSONEachRow lines, and rows under two names lines - and ClickHouse holds what the envelope stored (#12225)", async () => {
      const rows: Array<JSONObject> = goldenRows().get("LogItemV3")!;
      const columns: Array<string> = modelColumns(Log);
      const third: number = Math.ceil(rows.length / 3);

      // Before: the envelope.
      process.env["TELEMETRY_WRITER_NDJSON"] = "false";
      const envelope: ReturnType<typeof writerTier> = writerTier(
        [serviceFor(Log, "LogItemV3_threeReleasesByEnvelope")],
        rows.length,
      );
      const before: Array<PromiseSettledResult<void>> = await postAsWorkers(
        envelope.send,
        "LogItemV3_threeReleasesByEnvelope",
        rows,
        third,
      );
      delete process.env["TELEMETRY_WRITER_NDJSON"];

      const service: AnalyticsDatabaseService<AnalyticsBaseModel> = serviceFor(
        Log,
        "LogItemV3_threeReleases",
      );
      const linesInserts: jest.SpyInstance = jest.spyOn(
        service,
        "insertJsonEachRowLines",
      );
      const compactInserts: jest.SpyInstance = jest.spyOn(
        service,
        "insertJsonCompactLines",
      );
      const tier: ReturnType<typeof writerTier> = writerTier(
        [service],
        rows.length,
      );

      // All at once, so the writer inserts them from one batch.
      const settled: Array<PromiseSettledResult<void>> = (
        await Promise.all([
          // A worker from before #12225: JSONEachRow lines.
          postAsWorkers(
            tier.send,
            "LogItemV3_threeReleases",
            rows.slice(0, third),
            third,
            workerTarget("LogItemV3_threeReleases"),
            "older",
          ),
          // This release's: under the line naming every column of the model.
          postAsWorkers(
            tier.send,
            "LogItemV3_threeReleases",
            rows.slice(third, 2 * third),
            third,
            service as unknown as FanInInsertTarget,
            "this",
          ),
          // A release whose model names its columns in another order.
          postAsWorkers(
            tier.send,
            "LogItemV3_threeReleases",
            rows.slice(2 * third),
            third,
            workerTarget("LogItemV3_threeReleases", [...columns].reverse()),
            "other",
          ),
        ])
      ).flat();

      for (const result of [...before, ...settled]) {
        expect(result.status).toBe("fulfilled");
      }
      expect([...tier.formats].sort()).toEqual([
        "JSONCompactEachRowWithNames",
        "JSONCompactEachRowWithNames",
        "JSONEachRow",
      ]);

      // An insert for each way the batch's rows were written.
      expect(linesInserts).toHaveBeenCalledTimes(1);
      expect(compactInserts).toHaveBeenCalledTimes(2);
      expect(
        compactInserts.mock.calls
          .map((call: [JsonCompactEachRowLines, ...Array<unknown>]) => {
            return JSON.parse(call[0].names.toString("utf8")) as Array<string>;
          })
          .sort((a: Array<string>, b: Array<string>) => {
            return a[0]!.localeCompare(b[0]!);
          }),
      ).toEqual(
        [columns, [...columns].reverse()].sort(
          (a: Array<string>, b: Array<string>) => {
            return a[0]!.localeCompare(b[0]!);
          },
        ),
      );

      const byReleases: string = await stored("LogItemV3_threeReleases");

      expect(byReleases.split("\n").filter(Boolean)).toHaveLength(rows.length);
      expect(byReleases).toBe(
        await stored("LogItemV3_threeReleasesByEnvelope"),
      );
    });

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

    test("one worker's row ClickHouse cannot read, posted with its columns named once: its rows alone are refused, the others' stored (#12225)", async () => {
      const rows: Array<JSONObject> = goldenRows()
        .get("LogItemV3")!
        .slice(0, 9);
      const unreadable: Array<JSONObject> = rows.map(
        (row: JSONObject, index: number) => {
          return index === 5 ? { ...row, time: "not a time at all" } : row;
        },
      );

      const service: AnalyticsDatabaseService<AnalyticsBaseModel> = serviceFor(
        Log,
        "LogItemV3_oneCompactRowRefused",
      );
      const tier: ReturnType<typeof writerTier> = writerTier([service], 9);
      const settled: Array<PromiseSettledResult<void>> = await postAsWorkers(
        tier.send,
        "LogItemV3_oneCompactRowRefused",
        unreadable,
        3,
        service as unknown as FanInInsertTarget,
      );

      expect(new Set(tier.formats)).toEqual(
        new Set(["JSONCompactEachRowWithNames"]),
      );
      expect(
        settled.map((result: PromiseSettledResult<void>) => {
          return result.status;
        }),
      ).toEqual(["fulfilled", "rejected", "fulfilled"]);
      expect(
        String((settled[1] as PromiseRejectedResult).reason?.message),
      ).toContain("returned status 500");

      const keptIds: Array<string> = (
        await stored("LogItemV3_oneCompactRowRefused")
      )
        .split("\n")
        .filter(Boolean)
        .map((line: string) => {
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
