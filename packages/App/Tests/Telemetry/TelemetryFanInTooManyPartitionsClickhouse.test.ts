import fs from "fs";
import path from "path";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Log from "Common/Models/AnalyticsModels/Log";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import AnalyticsDatabaseService from "Common/Server/Services/AnalyticsDatabaseService";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import {
  FanInInsertError,
  FanInSubmitResult,
  FanInWriterOptions,
  TelemetryFanInWriter,
  isStorageRefusal,
  isTooManyPartitionsError,
  readAsyncInsertBufferSettingsFromEnv,
  type ClickHouseSettings,
} from "Common/Server/Utils/Telemetry/TelemetryFanInWriter";
import { JSONObject } from "Common/Types/JSON";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";

/*
 * ------------------------------------------------------------------
 * ROWS OVER TOO MANY DAYS FOR ONE INSERT, ON A REAL CLICKHOUSE (#12221).
 *
 * The Log table is partitioned by day of event time, and ClickHouse
 * refuses an insert whose rows fall on more than
 * max_partitions_per_insert_block (100) days - an async insert as the
 * flush it is merged into, with every other insert in that flush. A
 * collector back-filling months of logs made every insert flushed with its
 * rows fail, and the fan-in writer retried and held them as if ClickHouse
 * were overloaded. Here, through the fan-in writer and
 * AnalyticsDatabaseService, into the Log table's columns and partitions:
 *
 *   - a job's rows over 150 days, merged with other jobs' rows of today,
 *     are all stored, nothing held, and the rows inserted again counted;
 *   - so are another pod's rows ClickHouse flushed together with them;
 *   - a job's rows over 1,200 days - more than the 1,000 an insert made
 *     again may write - fail alone and at once, the others' stored;
 *   - and the parts a back-fill of 30 days adds: at most one a day each
 *     insert holds - the bound, with merges stopped;
 *   - with the settings every writer inserts with (#12509), a back-fill
 *     over 150 days and another pod's rows of today are stored in the
 *     flush they share, nothing refused or made again, whether the insert
 *     waits for the flush or not; without them, a flush ClickHouse refused
 *     while nobody waited lost both pods' rows, unheard.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18125:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18125 \
 *     npx jest Tests/Telemetry/TelemetryFanInTooManyPartitionsClickhouse.test.ts
 *
 * The App Test workflow provides the server.
 * ------------------------------------------------------------------
 */

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(180000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `fanin_partitions_test_${process.pid}_${Date.now()}`;

const DAY_MS: number = 24 * 60 * 60 * 1000;

// A log row ingest writes (IngestRowsByteForByte), the template of every row here.
function templateRow(): JSONObject {
  const file: string = path.join(
    __dirname,
    "Fixtures",
    "IngestRowsByteForByte",
    "logs.jsonl",
  );
  const line: string | undefined = fs
    .readFileSync(file, "utf-8")
    .split("\n")
    .find((candidate: string): boolean => {
      return candidate.startsWith("{");
    });

  return JSON.parse(line!) as JSONObject;
}

const TEMPLATE: JSONObject = templateRow();

let nextId: number = 0;

// A log row of `job`'s, at `at`.
function logRow(job: string, at: Date): JSONObject {
  nextId++;

  return {
    ...TEMPLATE,
    _id: `019a1f2e-1b40-7000-8000-${nextId.toString(16).padStart(12, "0")}`,
    time: `${at.toISOString().replace("T", " ").replace("Z", "")}000000`,
    timeUnixNano: `${at.getTime()}000000`,
    body: `${job} ${at.toISOString()}`,
  };
}

// `perDay` rows of `job`'s on each of `days` days from `from`.
function rowsOverDays(
  job: string,
  from: Date,
  days: number,
  perDay: number = 1,
): Array<JSONObject> {
  const rows: Array<JSONObject> = [];

  for (let day: number = 0; day < days; day++) {
    for (let index: number = 0; index < perDay; index++) {
      rows.push(logRow(job, new Date(from.getTime() + day * DAY_MS + index)));
    }
  }

  return rows;
}

const BACKFILL_FROM: Date = new Date(Date.UTC(2025, 0, 1, 12, 0, 0));

// "Today": a day the back-fills here, but the longest, do not fall on.
const TODAY: Date = new Date(Date.UTC(2026, 5, 1, 12, 0, 0));

// `count` rows of `job`'s, today: live telemetry.
function rowsOfToday(job: string, count: number): Array<JSONObject> {
  const rows: Array<JSONObject> = [];

  for (let index: number = 0; index < count; index++) {
    rows.push(logRow(job, new Date(TODAY.getTime() + index)));
  }

  return rows;
}

integration(
  "rows over too many days for one insert are stored, and fail no one else's (#12221)",
  () => {
    let clickhouse: ClickhouseDatabase;
    let client: ClickhouseClient;
    let savedWait: string | undefined;
    let rowsCounted: Array<{ rows: number; table: unknown }>;

    async function createLogTable(tableName: string): Promise<void> {
      const model: AnalyticsBaseModel = new Log();
      const generator: StatementGenerator<AnalyticsBaseModel> =
        new StatementGenerator<AnalyticsBaseModel>({
          modelType: Log,
          database: clickhouse,
        });
      const columns: Statement = generator.toColumnsCreateStatement(
        model.tableColumns,
      );

      await client.command({
        query: `CREATE TABLE ${database}.${tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
        query_params: columns.query_params,
      });

      // Every part an insert writes stays one: the most a back-fill adds.
      await client.command({
        query: `SYSTEM STOP MERGES ${database}.${tableName}`,
      });
    }

    // A service inserting into `tableName`, through this ClickHouse.
    function logServiceFor(
      tableName: string,
    ): AnalyticsDatabaseService<AnalyticsBaseModel> {
      const service: AnalyticsDatabaseService<AnalyticsBaseModel> =
        new AnalyticsDatabaseService<AnalyticsBaseModel>({
          modelType: Log,
          database: clickhouse,
          ingestDatabase: clickhouse,
        });

      (service.model as unknown as { tableName: string }).tableName = tableName;

      return service;
    }

    /*
     * A fan-in writer as a worker's: it may hold an insert for an hour, on
     * a clock its backoff sleeps move on, every sleep recorded.
     */
    function makeWriter(overrides?: Partial<FanInWriterOptions>): {
      writer: TelemetryFanInWriter;
      sleeps: Array<number>;
    } {
      const sleeps: Array<number> = [];
      let nowMs: number = Date.now();

      const writer: TelemetryFanInWriter = new TelemetryFanInWriter({
        maxBatchRows: 100_000,
        maxWaitMs: 60_000,
        maxConcurrentInserts: 4,
        maxPendingRows: 1_000_000,
        retryMaxAttempts: 3,
        retryBaseDelayMs: 1,
        retryMaxDelayMs: 5,
        holdMaxMs: 60 * 60 * 1000,
        holdRetryMaxDelayMs: 60_000,
        now: (): number => {
          return nowMs;
        },
        sleep: async (ms: number): Promise<void> => {
          sleeps.push(ms);
          nowMs += ms;
        },
        isShuttingDown: (): boolean => {
          return false;
        },
        whenShuttingDown: (): Promise<void> => {
          return new Promise<void>(() => {
            // never
          });
        },
        ...overrides,
      });

      return { writer, sleeps };
    }

    async function storedCount(tableName: string): Promise<number> {
      const result: { json: () => Promise<Array<{ rows: string }>> } =
        (await client.query({
          query: `SELECT count() AS rows FROM ${database}.${tableName}`,
          format: "JSONEachRow",
        })) as unknown as { json: () => Promise<Array<{ rows: string }>> };

      return Number((await result.json())[0]!.rows);
    }

    // The table's bodies that start with `job`.
    async function storedOf(tableName: string, job: string): Promise<number> {
      const result: { json: () => Promise<Array<{ rows: string }>> } =
        (await client.query({
          query: `SELECT count() AS rows FROM ${database}.${tableName} WHERE startsWith(body, {job:String})`,
          query_params: { job: `${job} ` },
          format: "JSONEachRow",
        })) as unknown as { json: () => Promise<Array<{ rows: string }>> };

      return Number((await result.json())[0]!.rows);
    }

    async function activeParts(
      tableName: string,
    ): Promise<{ parts: number; partitions: number }> {
      const result: {
        json: () => Promise<Array<{ parts: string; partitions: string }>>;
      } = (await client.query({
        query: `SELECT count() AS parts, uniqExact(partition) AS partitions FROM system.parts WHERE database = {database:String} AND table = {table:String} AND active`,
        query_params: { database, table: tableName },
        format: "JSONEachRow",
      })) as unknown as {
        json: () => Promise<Array<{ parts: string; partitions: string }>>;
      };
      const row: { parts: string; partitions: string } = (
        await result.json()
      )[0]!;

      return { parts: Number(row.parts), partitions: Number(row.partitions) };
    }

    beforeAll(async (): Promise<void> => {
      savedWait = process.env["TELEMETRY_WAIT_FOR_ASYNC_INSERT"];
      // An insert is acked once its flush is stored: as by default.
      delete process.env["TELEMETRY_WAIT_FOR_ASYNC_INSERT"];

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
        request_timeout: 120000,
        // As the App's pools send them.
        compression: { request: true, response: true },
      };

      clickhouse = new ClickhouseDatabase(options);
      client = await clickhouse.connect(options);
    });

    beforeEach(() => {
      rowsCounted = [];
      jest
        .spyOn(AppMetrics, "getFanInTooManyPartitionsRowsCounter")
        .mockReturnValue({
          add: (rows: number, attributes: Record<string, unknown>): void => {
            rowsCounted.push({
              rows,
              table: attributes["db.collection.name"],
            });
          },
        } as unknown as ReturnType<
          typeof AppMetrics.getFanInTooManyPartitionsRowsCounter
        >);
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    afterAll(async (): Promise<void> => {
      if (client) {
        await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
      }

      if (clickhouse) {
        await clickhouse.disconnect();
      }

      if (savedWait === undefined) {
        delete process.env["TELEMETRY_WAIT_FOR_ASYNC_INSERT"];
      } else {
        process.env["TELEMETRY_WAIT_FOR_ASYNC_INSERT"] = savedWait;
      }
    });

    test("a job's rows over 150 days, merged with other jobs' rows of today: every row is stored, nothing held, the rows inserted again counted", async () => {
      const table: string = "LogItemV3_backfill150";
      await createLogTable(table);
      const { writer, sleeps } = makeWriter();
      const service: AnalyticsDatabaseService<AnalyticsBaseModel> =
        logServiceFor(table);

      const results: Array<FanInSubmitResult> = [
        await writer.submit(service, rowsOfToday("first", 5), {
          mayBeHeld: true,
        }),
        await writer.submit(
          service,
          rowsOverDays("backfill", BACKFILL_FROM, 150),
          { mayBeHeld: true },
        ),
        await writer.submit(service, rowsOfToday("last", 5), {
          mayBeHeld: true,
        }),
      ];
      await writer.flushAll();

      for (const result of results) {
        await expect(result.flushed).resolves.toBeUndefined();
      }

      expect(await storedCount(table)).toBe(160);
      expect(await storedOf(table, "backfill")).toBe(150);
      // A part a day: 150 days of the back-fill, and today.
      expect(await activeParts(table)).toEqual({
        parts: 151,
        partitions: 151,
      });

      // Made again at once: no backoff, nothing held.
      expect(sleeps).toEqual([]);
      expect(writer.getHeldInsertCounts()).toEqual({});
      expect(rowsCounted).toEqual([{ rows: 160, table: table }]);
    });

    test("another pod's rows of today, flushed by ClickHouse with a back-fill's, are stored too", async () => {
      const table: string = "LogItemV3_twoPods";
      await createLogTable(table);

      /*
       * Two pods' inserts with the same settings, sent together: ClickHouse
       * merges them into one flush, and refused that flush both failed.
       */
      const flushedTogether: Partial<FanInWriterOptions> = {
        // Settings ClickHouse knows, if not this client's typings.
        insertClickhouseSettings: {
          async_insert_busy_timeout_ms: 2000,
          async_insert_busy_timeout_min_ms: 2000,
          async_insert_use_adaptive_busy_timeout: 0,
        } as ClickHouseSettings,
      };
      const backfilling: {
        writer: TelemetryFanInWriter;
        sleeps: Array<number>;
      } = makeWriter(flushedTogether);
      const live: { writer: TelemetryFanInWriter; sleeps: Array<number> } =
        makeWriter(flushedTogether);

      const backfill: FanInSubmitResult = await backfilling.writer.submit(
        logServiceFor(table),
        rowsOverDays("backfill", BACKFILL_FROM, 150),
        { mayBeHeld: true },
      );
      const today: FanInSubmitResult = await live.writer.submit(
        logServiceFor(table),
        rowsOfToday("live", 5),
        { mayBeHeld: true },
      );
      await Promise.all([
        backfilling.writer.flushAll(),
        live.writer.flushAll(),
      ]);

      await expect(backfill.flushed).resolves.toBeUndefined();
      await expect(today.flushed).resolves.toBeUndefined();

      expect(await storedOf(table, "backfill")).toBe(150);
      expect(await storedOf(table, "live")).toBe(5);

      // Both were refused for the flush they shared, and made again.
      expect(rowsCounted).toEqual(
        expect.arrayContaining([
          { rows: 150, table: table },
          { rows: 5, table: table },
        ]),
      );
      expect(backfilling.sleeps).toEqual([]);
      expect(live.sleeps).toEqual([]);
      expect(live.writer.getHeldInsertCounts()).toEqual({});
    });

    /*
     * Two pods' writers with the settings every writer inserts with
     * (readAsyncInsertBufferSettingsFromEnv), the flush made long enough
     * for both pods' inserts to share it.
     */
    function sharedFlushSettings(
      base: ClickHouseSettings,
    ): Partial<FanInWriterOptions> {
      return {
        // Settings ClickHouse knows, if not this client's typings.
        insertClickhouseSettings: {
          ...base,
          async_insert_busy_timeout_ms: 2000,
          async_insert_busy_timeout_min_ms: 2000,
          async_insert_use_adaptive_busy_timeout: 0,
        } as ClickHouseSettings,
      };
    }

    // The flushes ClickHouse made of the table's async inserts, and how each went.
    async function flushesOf(
      tableName: string,
    ): Promise<{ flushes: number; statuses: Array<string> }> {
      await client.command({ query: "SYSTEM FLUSH LOGS" });

      const result: {
        json: () => Promise<
          Array<{ flushes: string; statuses: Array<string> }>
        >;
      } = (await client.query({
        query: `SELECT uniqExact(flush_query_id) AS flushes, groupUniqArray(toString(status)) AS statuses FROM system.asynchronous_insert_log WHERE database = {database:String} AND table = {table:String}`,
        query_params: { database, table: tableName },
        format: "JSONEachRow",
      })) as unknown as {
        json: () => Promise<
          Array<{ flushes: string; statuses: Array<string> }>
        >;
      };
      const row: { flushes: string; statuses: Array<string> } = (
        await result.json()
      )[0]!;

      return { flushes: Number(row.flushes), statuses: row.statuses };
    }

    // A back-fill's pod and a live pod, submitting together.
    async function backfillBesideLiveRows(
      table: string,
      settings: Partial<FanInWriterOptions>,
    ): Promise<{
      backfill: FanInSubmitResult;
      today: FanInSubmitResult;
      sleeps: Array<number>;
    }> {
      const backfilling: {
        writer: TelemetryFanInWriter;
        sleeps: Array<number>;
      } = makeWriter(settings);
      const live: { writer: TelemetryFanInWriter; sleeps: Array<number> } =
        makeWriter(settings);

      const backfill: FanInSubmitResult = await backfilling.writer.submit(
        logServiceFor(table),
        rowsOverDays("backfill", BACKFILL_FROM, 150),
        { mayBeHeld: true },
      );
      const today: FanInSubmitResult = await live.writer.submit(
        logServiceFor(table),
        rowsOfToday("live", 5),
        { mayBeHeld: true },
      );
      await Promise.all([
        backfilling.writer.flushAll(),
        live.writer.flushAll(),
      ]);

      return {
        backfill,
        today,
        sleeps: [...backfilling.sleeps, ...live.sleeps],
      };
    }

    test("with the settings every writer inserts with, a back-fill over 150 days and another pod's rows of today are stored in the flush they share: nothing refused or made again (#12509)", async () => {
      const table: string = "LogItemV3_sharedFlush";
      await createLogTable(table);

      const sent: {
        backfill: FanInSubmitResult;
        today: FanInSubmitResult;
        sleeps: Array<number>;
      } = await backfillBesideLiveRows(
        table,
        sharedFlushSettings(readAsyncInsertBufferSettingsFromEnv()),
      );

      await expect(sent.backfill.flushed).resolves.toBeUndefined();
      await expect(sent.today.flushed).resolves.toBeUndefined();

      expect(await storedOf(table, "backfill")).toBe(150);
      expect(await storedOf(table, "live")).toBe(5);
      // One flush of both pods' inserts, which ClickHouse stored.
      expect(await flushesOf(table)).toEqual({ flushes: 1, statuses: ["Ok"] });
      // A part a day, as the flush's rows fall: 150 days and today.
      expect(await activeParts(table)).toEqual({
        parts: 151,
        partitions: 151,
      });
      // Nothing refused, so nothing made again or held.
      expect(rowsCounted).toEqual([]);
      expect(sent.sleeps).toEqual([]);
    });

    describe("an insert that does not wait for its flush (TELEMETRY_WAIT_FOR_ASYNC_INSERT=false)", () => {
      beforeEach(() => {
        process.env["TELEMETRY_WAIT_FOR_ASYNC_INSERT"] = "false";
      });

      afterEach(() => {
        delete process.env["TELEMETRY_WAIT_FOR_ASYNC_INSERT"];
      });

      // Every flush ClickHouse still has buffered, made now.
      async function flushBuffers(): Promise<void> {
        await client.command({ query: "SYSTEM FLUSH ASYNC INSERT QUEUE" });
      }

      test("stores a back-fill over 150 days and another pod's rows of today, flushed together, with the settings every writer inserts with (#12509)", async () => {
        const table: string = "LogItemV3_sharedFlushNoWait";
        await createLogTable(table);

        const sent: {
          backfill: FanInSubmitResult;
          today: FanInSubmitResult;
          sleeps: Array<number>;
        } = await backfillBesideLiveRows(
          table,
          sharedFlushSettings(readAsyncInsertBufferSettingsFromEnv()),
        );
        await expect(sent.backfill.flushed).resolves.toBeUndefined();
        await expect(sent.today.flushed).resolves.toBeUndefined();
        await flushBuffers();

        expect(await storedOf(table, "backfill")).toBe(150);
        expect(await storedOf(table, "live")).toBe(5);
        expect(await flushesOf(table)).toEqual({
          flushes: 1,
          statuses: ["Ok"],
        });
      });

      test("without them, the flush ClickHouse refused lost both pods' rows, though both were acknowledged", async () => {
        const table: string = "LogItemV3_refusedNoWait";
        await createLogTable(table);

        const sent: {
          backfill: FanInSubmitResult;
          today: FanInSubmitResult;
          sleeps: Array<number>;
        } = await backfillBesideLiveRows(table, sharedFlushSettings({}));
        // Acknowledged once buffered: nobody hears what the flush did.
        await expect(sent.backfill.flushed).resolves.toBeUndefined();
        await expect(sent.today.flushed).resolves.toBeUndefined();
        await flushBuffers();

        expect(await storedCount(table)).toBe(0);
        expect(await flushesOf(table)).toEqual({
          flushes: 1,
          statuses: ["FlushError"],
        });
        expect(rowsCounted).toEqual([]);
      });
    });

    test("a job's rows over 1,200 days fail alone and at once, never held; the jobs merged with it are stored", async () => {
      const table: string = "LogItemV3_backfill1200";
      await createLogTable(table);
      const { writer, sleeps } = makeWriter();
      const service: AnalyticsDatabaseService<AnalyticsBaseModel> =
        logServiceFor(table);

      const first: FanInSubmitResult = await writer.submit(
        service,
        rowsOfToday("first", 5),
        { mayBeHeld: true },
      );
      const backfill: FanInSubmitResult = await writer.submit(
        service,
        rowsOverDays("backfill", BACKFILL_FROM, 1200),
        { mayBeHeld: true },
      );
      // Its outcome, heard as soon as it fails.
      const backfillOutcome: Promise<unknown> = backfill.flushed.then(
        () => {
          return null;
        },
        (err: unknown) => {
          return err;
        },
      );
      const last: FanInSubmitResult = await writer.submit(
        service,
        rowsOfToday("last", 5),
        { mayBeHeld: true },
      );
      await writer.flushAll();

      await expect(first.flushed).resolves.toBeUndefined();
      await expect(last.flushed).resolves.toBeUndefined();

      const failure: unknown = await backfillOutcome;
      expect(failure).toBeInstanceOf(FanInInsertError);
      expect(
        isTooManyPartitionsError((failure as FanInInsertError).causeError),
      ).toBe(true);
      expect((failure as Error).message).toContain("more than 1000");
      // Not storage pushing back: its job does not count it as such.
      expect(isStorageRefusal(failure)).toBe(false);

      expect(await storedCount(table)).toBe(10);
      expect(await storedOf(table, "backfill")).toBe(0);
      // The refused rows wrote no part: today's partition alone has any.
      expect((await activeParts(table)).partitions).toBe(1);

      expect(sleeps).toEqual([]);
      expect(writer.getHeldInsertCounts()).toEqual({});
      expect(rowsCounted).toEqual([{ rows: 1210, table: table }]);
    });

    test("a back-fill of 30 days adds at most a part a day each insert holds, as ClickHouse writes it", async () => {
      const backfillTable: string = "LogItemV3_backfill30";
      const liveTable: string = "LogItemV3_live30";
      await createLogTable(backfillTable);
      await createLogTable(liveTable);

      const inserts: number = 5;
      const days: number = 30;
      const perDay: number = 20;

      // Five inserts of the same 30 days, and as many rows, one after another.
      for (let insert: number = 0; insert < inserts; insert++) {
        for (const [table, rows] of [
          [
            backfillTable,
            rowsOverDays(
              `backfill${insert}`,
              new Date(BACKFILL_FROM.getTime() + insert * 1000),
              days,
              perDay,
            ),
          ],
          [liveTable, rowsOfToday(`live${insert}`, days * perDay)],
        ] as Array<[string, Array<JSONObject>]>) {
          const { writer } = makeWriter();
          const result: FanInSubmitResult = await writer.submit(
            logServiceFor(table),
            rows,
            { mayBeHeld: true },
          );
          await writer.flushAll();
          await expect(result.flushed).resolves.toBeUndefined();
        }
      }

      expect(await storedCount(backfillTable)).toBe(inserts * days * perDay);
      expect(await storedCount(liveTable)).toBe(inserts * days * perDay);

      /*
       * The bound (#12221): an insert writes a part for each day its rows
       * fall on - here 30, where the same rows of one day write 1 - before
       * merges fold a day's parts together. An async flush holds at most
       * 100 days (max_partitions_per_insert_block); an insert ClickHouse
       * refused for more, made again on its own, at most 1,000.
       */
      expect(await activeParts(backfillTable)).toEqual({
        parts: inserts * days,
        partitions: days,
      });
      expect(await activeParts(liveTable)).toEqual({
        parts: inserts,
        partitions: 1,
      });
      // Under 100 days a flush, nothing was refused or made again.
      expect(rowsCounted).toEqual([]);
    });
  },
);

describe("TelemetryFanInTooManyPartitionsClickhouse needs its server in CI", () => {
  test("TEST_CLICKHOUSE_URL is set wherever CI runs this suite", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
