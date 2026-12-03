import API from "../../../Utils/API";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import {
  FanInInsertTarget,
  FanInInsertTransport,
  FanInSubmitResult,
  FanInWriterOptions,
  TelemetryFanInWriter,
  estimateRowsBytes,
  readFanInWriterOptionsFromEnv,
} from "../../../Server/Utils/Telemetry/TelemetryFanInWriter";
import {
  createTelemetryWriterTransport,
  isTelemetryWriterCompressionEnabled,
} from "../../../Server/Utils/Telemetry/TelemetryWriterClient";
import {
  ScalarEntityKeys,
  emptyScalarEntityKeys,
  getScalarEntityKeyColumns,
} from "../../../Server/Services/OpenTelemetryIngestService";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import zlib from "zlib";

const TARGET: FanInInsertTarget = {
  model: { tableName: "LogItemV3" },
  insertJsonRows: async (): Promise<void> => {
    return;
  },
};

describe("ClickHouse ingestion, TelemetryWriterClient, and Fan-In byte-cap optimizations", () => {
  const savedWriterUrl: string | undefined =
    process.env["TELEMETRY_WRITER_URL"];
  const savedWriterCompress: string | undefined =
    process.env["TELEMETRY_WRITER_COMPRESS"];
  const savedWriterNdjson: string | undefined =
    process.env["TELEMETRY_WRITER_NDJSON"];
  const savedMaxBatchBytes: string | undefined =
    process.env["TELEMETRY_FANIN_MAX_BATCH_BYTES"];
  const savedMaxPendingBytes: string | undefined =
    process.env["TELEMETRY_FANIN_MAX_PENDING_BYTES"];

  beforeEach(() => {
    process.env["TELEMETRY_WRITER_URL"] = "http://telemetry-writer:3002";
    delete process.env["TELEMETRY_WRITER_COMPRESS"];
    /*
     * The JSON envelope, as TELEMETRY_WRITER_NDJSON=false posts it; NDJSON
     * is TelemetryWriterClient.test.ts's (#12220).
     */
    process.env["TELEMETRY_WRITER_NDJSON"] = "false";
    delete process.env["TELEMETRY_FANIN_MAX_BATCH_BYTES"];
    delete process.env["TELEMETRY_FANIN_MAX_PENDING_BYTES"];
  });

  afterEach(() => {
    jest.restoreAllMocks();
    if (savedWriterUrl === undefined) {
      delete process.env["TELEMETRY_WRITER_URL"];
    } else {
      process.env["TELEMETRY_WRITER_URL"] = savedWriterUrl;
    }
    if (savedWriterCompress === undefined) {
      delete process.env["TELEMETRY_WRITER_COMPRESS"];
    } else {
      process.env["TELEMETRY_WRITER_COMPRESS"] = savedWriterCompress;
    }
    if (savedWriterNdjson === undefined) {
      delete process.env["TELEMETRY_WRITER_NDJSON"];
    } else {
      process.env["TELEMETRY_WRITER_NDJSON"] = savedWriterNdjson;
    }
    if (savedMaxBatchBytes === undefined) {
      delete process.env["TELEMETRY_FANIN_MAX_BATCH_BYTES"];
    } else {
      process.env["TELEMETRY_FANIN_MAX_BATCH_BYTES"] = savedMaxBatchBytes;
    }
    if (savedMaxPendingBytes === undefined) {
      delete process.env["TELEMETRY_FANIN_MAX_PENDING_BYTES"];
    } else {
      process.env["TELEMETRY_FANIN_MAX_PENDING_BYTES"] = savedMaxPendingBytes;
    }
  });

  describe("TelemetryWriterClient single-pass serialization and opt-in gzip", () => {
    test("defaultPost serializes multi-row body once and sends pre-serialized Buffer", async () => {
      const capturedPosts: Array<{
        data: unknown;
        headers: Record<string, string> | undefined;
      }> = [];

      jest.spyOn(API, "post").mockImplementation((async (opts: {
        data?: unknown;
        headers?: Record<string, string>;
      }) => {
        capturedPosts.push({ data: opts.data, headers: opts.headers });
        return new HTTPResponse<JSONObject>(200, { ok: true }, {});
      }) as typeof API.post);

      const stringifySpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        JSON,
        "stringify",
      );

      const transport: FanInInsertTransport = createTelemetryWriterTransport();
      await transport(TARGET, [{ body: "log-1" }, { body: "log-2" }], {
        dedupToken: "tok-1",
        clickhouseSettings: undefined,
      });

      expect(stringifySpy).toHaveBeenCalledTimes(1);
      expect(capturedPosts).toHaveLength(1);
      expect(Buffer.isBuffer(capturedPosts[0]!.data)).toBe(true);
      expect(capturedPosts[0]!.headers?.["Content-Type"]).toBe(
        "application/json",
      );
      expect(capturedPosts[0]!.headers?.["Content-Encoding"]).toBeUndefined();

      const decoded: JSONObject = JSON.parse(
        (capturedPosts[0]!.data as Buffer).toString("utf8"),
      ) as JSONObject;
      expect(decoded["tableName"]).toBe("LogItemV3");
      expect(decoded["rows"]).toEqual([{ body: "log-1" }, { body: "log-2" }]);
    });

    test("opt-in TELEMETRY_WRITER_COMPRESS=true gzips large payloads", async () => {
      process.env["TELEMETRY_WRITER_COMPRESS"] = "true";
      expect(isTelemetryWriterCompressionEnabled()).toBe(true);

      const capturedPosts: Array<{
        data: unknown;
        headers: Record<string, string> | undefined;
      }> = [];

      jest.spyOn(API, "post").mockImplementation((async (opts: {
        data?: unknown;
        headers?: Record<string, string>;
      }) => {
        capturedPosts.push({ data: opts.data, headers: opts.headers });
        return new HTTPResponse<JSONObject>(200, { ok: true }, {});
      }) as typeof API.post);

      const transport: FanInInsertTransport = createTelemetryWriterTransport();
      const wideRow: JSONObject = { body: "a".repeat(8000) };
      await transport(TARGET, [wideRow, { body: "b".repeat(8000) }], {
        dedupToken: "tok-gz",
        clickhouseSettings: undefined,
      });

      expect(capturedPosts).toHaveLength(1);
      const sentBuffer: Buffer = capturedPosts[0]!.data as Buffer;
      expect(Buffer.isBuffer(sentBuffer)).toBe(true);
      expect(capturedPosts[0]!.headers?.["Content-Encoding"]).toBe("gzip");
      expect(sentBuffer.byteLength).toBeLessThan(1000);

      const inflated: JSONObject = JSON.parse(
        zlib.gunzipSync(sentBuffer).toString("utf8"),
      ) as JSONObject;
      expect((inflated["rows"] as Array<JSONObject>).length).toBe(2);
    });
  });

  describe("TelemetryFanInWriter byte-bounded batching and backpressure", () => {
    test("estimateRowsBytes scales with payload size without calling JSON.stringify", () => {
      const stringifySpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        JSON,
        "stringify",
      );
      const smallBytes: number = estimateRowsBytes([{ a: "hi" }]);
      const largeBytes: number = estimateRowsBytes([
        { body: "x".repeat(10_000), tags: Array(100).fill("tag-val") },
      ]);

      expect(stringifySpy).not.toHaveBeenCalled();
      expect(smallBytes).toBeGreaterThan(0);
      expect(largeBytes).toBeGreaterThan(10_000);
    });

    test("maxBatchBytes flushes wide rows before maxBatchRows is reached", async () => {
      const batches: Array<Array<JSONObject>> = [];
      const target: FanInInsertTarget = {
        model: { tableName: "WideLog" },
        insertJsonRows: async (rows: Array<JSONObject>): Promise<void> => {
          batches.push(rows);
        },
      };

      const writer: TelemetryFanInWriter = new TelemetryFanInWriter({
        maxBatchRows: 100_000,
        maxBatchBytes: 2000,
        maxWaitMs: 60_000,
        maxConcurrentInserts: 2,
        maxPendingRows: 200_000,
        maxPendingBytes: 100_000,
        retryMaxAttempts: 1,
        retryBaseDelayMs: 1,
        retryMaxDelayMs: 1,
      });

      const sub1: FanInSubmitResult = await writer.submit(target, [
        { body: "x".repeat(1200) },
      ]);
      expect(batches).toHaveLength(0);

      /*
       * Crossing maxBatchBytes immediately cuts and flushes sub1 (respecting
       * submission boundaries), while sub2 starts the next batch.
       */
      const sub2: FanInSubmitResult = await writer.submit(target, [
        { body: "y".repeat(1200) },
      ]);

      await sub1.flushed;
      expect(batches).toHaveLength(1);
      expect(batches[0]).toEqual([{ body: "x".repeat(1200) }]);

      await writer.flushAll();
      await sub2.flushed;
      expect(batches).toHaveLength(2);
      expect(writer.getPendingBytes()).toBe(0);
    });

    test("maxPendingBytes suspends submitters until in-flight wide batches finish", async () => {
      let releaseFirstInsert: (() => void) | null = null;
      const target: FanInInsertTarget = {
        model: { tableName: "WideBackpressure" },
        insertJsonRows: async (): Promise<void> => {
          if (!releaseFirstInsert) {
            await new Promise<void>((resolve: () => void) => {
              releaseFirstInsert = resolve;
            });
          }
        },
      };

      const writer: TelemetryFanInWriter = new TelemetryFanInWriter({
        maxBatchRows: 100_000,
        maxBatchBytes: 1000,
        maxWaitMs: 60_000,
        maxConcurrentInserts: 1,
        maxPendingRows: 200_000,
        maxPendingBytes: 1500,
        retryMaxAttempts: 1,
        retryBaseDelayMs: 1,
        retryMaxDelayMs: 1,
      });

      const first: FanInSubmitResult = await writer.submit(target, [
        { body: "a".repeat(2000) },
      ]);
      expect(writer.getPendingBytes()).toBeGreaterThanOrEqual(2000);

      let secondAdmitted: boolean = false;
      const secondPromise: Promise<FanInSubmitResult> = writer
        .submit(target, [{ body: "b".repeat(500) }])
        .then((res: FanInSubmitResult) => {
          secondAdmitted = true;
          return res;
        });

      await Promise.resolve();
      await Promise.resolve();
      expect(secondAdmitted).toBe(false);

      releaseFirstInsert!();
      await first.flushed;
      const second: FanInSubmitResult = await secondPromise;
      expect(secondAdmitted).toBe(true);

      await writer.flushAll();
      await second.flushed;
      expect(writer.getPendingBytes()).toBe(0);
    });

    test("readFanInWriterOptionsFromEnv populates default and overridden byte caps", () => {
      const defaults: FanInWriterOptions = readFanInWriterOptionsFromEnv();
      expect(defaults.maxBatchBytes).toBe(32 * 1024 * 1024);
      expect(defaults.maxPendingBytes).toBe(128 * 1024 * 1024);

      process.env["TELEMETRY_FANIN_MAX_BATCH_BYTES"] = "4096";
      process.env["TELEMETRY_FANIN_MAX_PENDING_BYTES"] = "16384";
      const custom: FanInWriterOptions = readFanInWriterOptionsFromEnv();
      expect(custom.maxBatchBytes).toBe(4096);
      expect(custom.maxPendingBytes).toBe(16384);
    });
  });

  describe("ClickhouseConfig env-configurable compression", () => {
    test("CLICKHOUSE_COMPRESSION_REQUEST and CLICKHOUSE_COMPRESSION_RESPONSE can be disabled independently", () => {
      const prevReq: string | undefined =
        process.env["CLICKHOUSE_COMPRESSION_REQUEST"];
      const prevRes: string | undefined =
        process.env["CLICKHOUSE_COMPRESSION_RESPONSE"];
      try {
        process.env["CLICKHOUSE_COMPRESSION_REQUEST"] = "false";
        process.env["CLICKHOUSE_COMPRESSION_RESPONSE"] = "0";
        let loaded: {
          dataSourceOptions: {
            compression?: { request?: boolean; response?: boolean };
          };
          ingestDataSourceOptions: {
            compression?: { request?: boolean; response?: boolean };
          };
        } | null = null;

        jest.isolateModules(() => {
          /* eslint-disable @typescript-eslint/no-var-requires */
          // eslint-disable-next-line @typescript-eslint/no-require-imports
          loaded = require("../../../Server/Infrastructure/ClickhouseConfig");
          /* eslint-enable @typescript-eslint/no-var-requires */
        });

        expect(loaded!.dataSourceOptions.compression).toEqual({
          request: false,
          response: false,
        });
        expect(loaded!.ingestDataSourceOptions.compression).toEqual({
          request: false,
          response: false,
        });
      } finally {
        if (prevReq === undefined) {
          delete process.env["CLICKHOUSE_COMPRESSION_REQUEST"];
        } else {
          process.env["CLICKHOUSE_COMPRESSION_REQUEST"] = prevReq;
        }
        if (prevRes === undefined) {
          delete process.env["CLICKHOUSE_COMPRESSION_RESPONSE"];
        } else {
          process.env["CLICKHOUSE_COMPRESSION_RESPONSE"] = prevRes;
        }
      }
    });
  });

  describe("getScalarEntityKeyColumns zero-allocation fallback", () => {
    test("reuses a shared frozen fallback when scalarEntityKeys is absent while emptyScalarEntityKeys returns fresh copies", () => {
      const a: ScalarEntityKeys = getScalarEntityKeyColumns(undefined);
      const b: ScalarEntityKeys = getScalarEntityKeyColumns(null);
      expect(a).toBe(b);
      expect(Object.isFrozen(a)).toBe(true);

      const m1: ScalarEntityKeys = emptyScalarEntityKeys();
      const m2: ScalarEntityKeys = emptyScalarEntityKeys();
      expect(m1).not.toBe(m2);
      expect(m1).toEqual(a);
    });
  });
});
