import {
  FanInInsertError,
  FanInInsertTarget,
  FanInSubmitResult,
  TelemetryFanInWriter,
  TransientInsertError,
} from "../../../../Server/Utils/Telemetry/TelemetryFanInWriter";
import {
  DEFAULT_UNKNOWN_CONTENT_LENGTH_BYTES,
  DEFAULT_WRITER_MAX_INFLIGHT_BYTES,
  GZIP_INFLIGHT_EXPANSION_FACTOR,
  InflightGate,
  MAX_WRITER_NDJSON_HEADER_BYTES,
  TableTargetResolver,
  TelemetryWriterLinesInsertRequest,
  WriterInsertDeps,
  WriterInsertOutcome,
  WriterSubmitOptions,
  createTableTargetResolver,
  estimateWriterRequestBytes,
  handleParsedWriterInsert,
  handleWriterInsert,
  parseWriterInsertRequest,
  parseWriterNdjsonInsertRequest,
  readWriterMaxInflightBytesFromEnv,
  readWriterMaxInflightRequestsFromEnv,
  readWriterWaitForAsyncInsertFromEnv,
} from "../../../../Server/Utils/Telemetry/TelemetryWriterServer";
import JsonEachRowBody, {
  JsonEachRowLines,
} from "../../../../Server/Utils/AnalyticsDatabase/JsonEachRowBody";
import JsonCompactEachRowBody, {
  InsertLines,
  JsonCompactEachRowLines,
  isJsonCompactEachRowLines,
} from "../../../../Server/Utils/AnalyticsDatabase/JsonCompactEachRowBody";
import { encodeWriterNdjsonHeader } from "../../../../Server/Utils/Telemetry/TelemetryWriterClient";
import { JSONObject } from "../../../../Types/JSON";
import { type ClickHouseSettings } from "@clickhouse/client";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

jest.mock("../../../../Server/Utils/Logger", () => {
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

/*
 * Writer-tier request handling: admission gate, validation, table
 * resolution, and the HTTP status contract for insert outcomes.
 */

function makeTarget(tableName: string): FanInInsertTarget {
  return {
    model: { tableName },
    insertJsonRows: async (): Promise<void> => {
      // unused — deps.submit is mocked in these tests
    },
  };
}

type SubmitCall = {
  tableName: string;
  rows: Array<JSONObject>;
  dedupToken: string;
  clickhouseSettings: ClickHouseSettings | undefined;
  coalesce: boolean | undefined;
  due: boolean | undefined;
};

// An NDJSON insert's submission (submitLines): its lines, as they came.
type SubmitLinesCall = {
  tableName: string;
  lines: InsertLines;
  options: WriterSubmitOptions;
};

function makeDeps(data?: {
  flushed?: Promise<void>;
  forwardingEnabled?: boolean;
  tables?: Array<string>;
  waitForAsyncInsert?: boolean | undefined;
}): {
  deps: WriterInsertDeps;
  calls: Array<SubmitCall>;
  linesCalls: Array<SubmitLinesCall>;
} {
  const calls: Array<SubmitCall> = [];
  const linesCalls: Array<SubmitLinesCall> = [];
  const resolver: TableTargetResolver = createTableTargetResolver(
    (data?.tables ?? ["LogTable"]).map((name: string) => {
      return makeTarget(name);
    }),
  );
  const deps: WriterInsertDeps = {
    resolveTarget: resolver,
    forwardingEnabled: data?.forwardingEnabled ?? false,
    waitForAsyncInsert: data?.waitForAsyncInsert,
    submit: async (
      target: FanInInsertTarget,
      rows: Array<JSONObject>,
      options: {
        dedupToken: string;
        clickhouseSettings?: ClickHouseSettings | undefined;
        coalesce?: boolean | undefined;
        due?: boolean | undefined;
      },
    ): Promise<FanInSubmitResult> => {
      calls.push({
        tableName: target.model.tableName,
        rows,
        dedupToken: options.dedupToken,
        clickhouseSettings: options.clickhouseSettings,
        coalesce: options.coalesce,
        due: options.due,
      });
      return { flushed: data?.flushed ?? Promise.resolve() };
    },
    submitLines: async (
      target: FanInInsertTarget,
      lines: InsertLines,
      options: WriterSubmitOptions,
    ): Promise<FanInSubmitResult> => {
      linesCalls.push({
        tableName: target.model.tableName,
        lines,
        options,
      });
      return { flushed: data?.flushed ?? Promise.resolve() };
    },
  };
  return { deps, calls, linesCalls };
}

function validBody(overrides?: JSONObject): JSONObject {
  return {
    tableName: "LogTable",
    rows: [{ a: 1 }, { a: 2 }],
    dedupToken: "job-1:LogTable:0",
    ...overrides,
  };
}

describe("InflightGate", () => {
  test("admits up to the cap, then sheds until released", () => {
    const gate: InflightGate = new InflightGate(2);
    expect(gate.tryAcquire()).toBe(true);
    expect(gate.tryAcquire()).toBe(true);
    expect(gate.tryAcquire()).toBe(false);
    expect(gate.inflight).toBe(2);

    gate.release();
    expect(gate.tryAcquire()).toBe(true);
    expect(gate.tryAcquire()).toBe(false);
  });

  test("enforces the byte budget alongside the request cap and releases cleanly", () => {
    const gate: InflightGate = new InflightGate(10, 1000);
    expect(gate.tryAcquire(600)).toBe(true);
    expect(gate.inflight).toBe(1);
    expect(gate.inflightBytes).toBe(600);

    // Next request would exceed 1000 bytes -> shed.
    expect(gate.tryAcquire(500)).toBe(false);
    expect(gate.inflight).toBe(1);
    expect(gate.inflightBytes).toBe(600);

    // Smaller request fits exactly at 1000 bytes -> admitted.
    expect(gate.tryAcquire(400)).toBe(true);
    expect(gate.inflight).toBe(2);
    expect(gate.inflightBytes).toBe(1000);

    // At cap, even 0-byte requests are shed until capacity is freed.
    expect(gate.tryAcquire(0)).toBe(false);

    gate.release(600);
    expect(gate.inflight).toBe(1);
    expect(gate.inflightBytes).toBe(400);
    expect(gate.tryAcquire(500)).toBe(true);
    expect(gate.inflightBytes).toBe(900);

    gate.release(400);
    gate.release(500);
    expect(gate.inflight).toBe(0);
    expect(gate.inflightBytes).toBe(0);

    // Extra release clamps at 0.
    gate.release(100);
    expect(gate.inflight).toBe(0);
    expect(gate.inflightBytes).toBe(0);
  });

  test("a single request larger than maxBytes makes forward progress when idle while shedding concurrent traffic", () => {
    const gate: InflightGate = new InflightGate(10, 1000);
    expect(gate.tryAcquire(2500)).toBe(true);
    expect(gate.inflight).toBe(1);
    expect(gate.inflightBytes).toBe(2500);

    expect(gate.tryAcquire(10)).toBe(false);

    gate.release(2500);
    expect(gate.inflight).toBe(0);
    expect(gate.inflightBytes).toBe(0);
    expect(gate.tryAcquire(500)).toBe(true);
  });
});

describe("readWriterMaxInflightBytesFromEnv", () => {
  const saved: string | undefined =
    process.env["TELEMETRY_WRITER_MAX_INFLIGHT_BYTES"];

  afterEach(() => {
    if (saved === undefined) {
      delete process.env["TELEMETRY_WRITER_MAX_INFLIGHT_BYTES"];
    } else {
      process.env["TELEMETRY_WRITER_MAX_INFLIGHT_BYTES"] = saved;
    }
  });

  test("defaults to 256 MiB; honors valid overrides; rejects junk", () => {
    delete process.env["TELEMETRY_WRITER_MAX_INFLIGHT_BYTES"];
    expect(readWriterMaxInflightBytesFromEnv()).toBe(
      DEFAULT_WRITER_MAX_INFLIGHT_BYTES,
    );

    process.env["TELEMETRY_WRITER_MAX_INFLIGHT_BYTES"] = "67108864";
    expect(readWriterMaxInflightBytesFromEnv()).toBe(67108864);

    process.env["TELEMETRY_WRITER_MAX_INFLIGHT_BYTES"] = "0";
    expect(readWriterMaxInflightBytesFromEnv()).toBe(
      DEFAULT_WRITER_MAX_INFLIGHT_BYTES,
    );

    process.env["TELEMETRY_WRITER_MAX_INFLIGHT_BYTES"] = "bogus";
    expect(readWriterMaxInflightBytesFromEnv()).toBe(
      DEFAULT_WRITER_MAX_INFLIGHT_BYTES,
    );
  });
});

describe("estimateWriterRequestBytes", () => {
  const CAP: number = 50 * 1024 * 1024;

  test("uses Content-Length directly for uncompressed payloads and bounds by cap", () => {
    expect(estimateWriterRequestBytes({ "content-length": "12345" }, CAP)).toBe(
      12345,
    );
    expect(
      estimateWriterRequestBytes({ "content-length": String(CAP * 2) }, CAP),
    ).toBe(CAP);
  });

  test("scales compressed payloads by the expansion factor up to the cap", () => {
    expect(
      estimateWriterRequestBytes(
        { "content-length": "10000", "content-encoding": "gzip" },
        CAP,
      ),
    ).toBe(10000 * GZIP_INFLIGHT_EXPANSION_FACTOR);

    expect(
      estimateWriterRequestBytes(
        {
          "content-length": String(20 * 1024 * 1024),
          "content-encoding": "gzip",
        },
        CAP,
      ),
    ).toBe(CAP);
  });

  test("falls back to DEFAULT_UNKNOWN_CONTENT_LENGTH_BYTES when Content-Length is missing or invalid", () => {
    expect(estimateWriterRequestBytes({}, CAP)).toBe(
      DEFAULT_UNKNOWN_CONTENT_LENGTH_BYTES,
    );
    expect(estimateWriterRequestBytes({ "content-length": "nope" }, CAP)).toBe(
      DEFAULT_UNKNOWN_CONTENT_LENGTH_BYTES,
    );
    expect(estimateWriterRequestBytes({}, 4096)).toBe(4096);
  });
});

describe("readWriterWaitForAsyncInsertFromEnv", () => {
  const saved: string | undefined =
    process.env["TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT"];

  afterEach(() => {
    if (saved === undefined) {
      delete process.env["TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT"];
    } else {
      process.env["TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT"] = saved;
    }
  });

  test("returns undefined when unset/unrecognized and honors true/1/false/0", () => {
    delete process.env["TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT"];
    expect(readWriterWaitForAsyncInsertFromEnv()).toBeUndefined();

    process.env["TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT"] = "true";
    expect(readWriterWaitForAsyncInsertFromEnv()).toBe(true);

    process.env["TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT"] = " 1 ";
    expect(readWriterWaitForAsyncInsertFromEnv()).toBe(true);

    process.env["TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT"] = "false";
    expect(readWriterWaitForAsyncInsertFromEnv()).toBe(false);

    process.env["TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT"] = "0";
    expect(readWriterWaitForAsyncInsertFromEnv()).toBe(false);

    process.env["TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT"] = "maybe";
    expect(readWriterWaitForAsyncInsertFromEnv()).toBeUndefined();
  });
});

describe("readWriterMaxInflightRequestsFromEnv", () => {
  const saved: string | undefined =
    process.env["TELEMETRY_WRITER_MAX_INFLIGHT_REQUESTS"];

  afterEach(() => {
    if (saved === undefined) {
      delete process.env["TELEMETRY_WRITER_MAX_INFLIGHT_REQUESTS"];
    } else {
      process.env["TELEMETRY_WRITER_MAX_INFLIGHT_REQUESTS"] = saved;
    }
  });

  test("defaults to 100; honors valid overrides; rejects junk", () => {
    delete process.env["TELEMETRY_WRITER_MAX_INFLIGHT_REQUESTS"];
    expect(readWriterMaxInflightRequestsFromEnv()).toBe(100);

    process.env["TELEMETRY_WRITER_MAX_INFLIGHT_REQUESTS"] = "250";
    expect(readWriterMaxInflightRequestsFromEnv()).toBe(250);

    process.env["TELEMETRY_WRITER_MAX_INFLIGHT_REQUESTS"] = "-5";
    expect(readWriterMaxInflightRequestsFromEnv()).toBe(100);

    process.env["TELEMETRY_WRITER_MAX_INFLIGHT_REQUESTS"] = "abc";
    expect(readWriterMaxInflightRequestsFromEnv()).toBe(100);
  });
});

describe("parseWriterInsertRequest", () => {
  test("accepts a well-formed request", () => {
    const parsed: ReturnType<typeof parseWriterInsertRequest> =
      parseWriterInsertRequest(validBody({ clickhouseSettings: { x: 1 } }));
    expect(parsed).toEqual({
      tableName: "LogTable",
      rows: [{ a: 1 }, { a: 2 }],
      dedupToken: "job-1:LogTable:0",
      clickhouseSettings: { x: 1 },
    });
  });

  const badBodies: Array<{ label: string; body: unknown }> = [
    { label: "null body", body: null },
    { label: "array body", body: [] },
    { label: "string body", body: "hi" },
    { label: "missing tableName", body: validBody({ tableName: undefined }) },
    { label: "blank tableName", body: validBody({ tableName: "  " }) },
    { label: "rows not an array", body: validBody({ rows: "rows" }) },
    { label: "row is an array", body: validBody({ rows: [[1]] }) },
    { label: "row is null", body: validBody({ rows: [null] }) },
    { label: "missing dedupToken", body: validBody({ dedupToken: undefined }) },
    { label: "blank dedupToken", body: validBody({ dedupToken: " " }) },
    {
      label: "clickhouseSettings is an array",
      body: validBody({ clickhouseSettings: [1] }),
    },
  ];
  for (const { label, body } of badBodies) {
    test(`rejects ${label}`, () => {
      const parsed: ReturnType<typeof parseWriterInsertRequest> =
        parseWriterInsertRequest(body);
      expect("error" in parsed).toBe(true);
    });
  }
});

describe("handleWriterInsert", () => {
  test("200 after rows durably land; token and settings pass through", async () => {
    const { deps, calls } = makeDeps();
    const outcome: WriterInsertOutcome = await handleWriterInsert(
      validBody({ clickhouseSettings: { async_insert: 1 } }),
      deps,
    );

    expect(outcome.statusCode).toBe(200);
    expect(outcome.body).toEqual({ rowsAccepted: 2 });
    expect(calls).toHaveLength(1);
    expect(calls[0]!.tableName).toBe("LogTable");
    expect(calls[0]!.dedupToken).toBe("job-1:LogTable:0");
    expect(calls[0]!.clickhouseSettings).toEqual({ async_insert: 1 });
  });

  /*
   * Cross-worker batch coalescing (#11739, #11726): async worker POSTs are
   * submitted WITHOUT `due: true` and WITH `coalesce: true` so TableBuffer
   * merges concurrent worker submissions up to maxBatchRows/maxWaitMs into a
   * single large ClickHouse INSERT instead of firing one INSERT per worker.
   */
  test("async worker submissions coalesce across workers (no due: true, coalesce: true)", async () => {
    const { deps, calls } = makeDeps();
    await handleWriterInsert(validBody(), deps);

    expect(calls).toHaveLength(1);
    expect(calls[0]!.due).toBeUndefined();
    expect(calls[0]!.coalesce).toBe(true);
  });

  test("explicit synchronous inserts (async_insert: 0) keep coalesce: false to preserve dedup tokens", async () => {
    const { deps, calls } = makeDeps();
    await handleWriterInsert(
      validBody({ clickhouseSettings: { async_insert: 0 } }),
      deps,
    );

    expect(calls).toHaveLength(1);
    expect(calls[0]!.coalesce).toBe(false);
    expect(calls[0]!.clickhouseSettings).toEqual({ async_insert: 0 });
  });

  test("waitForAsyncInsert override attaches wait_for_async_insert without clobbering existing settings", async () => {
    const { deps, calls } = makeDeps({ waitForAsyncInsert: true });
    await handleWriterInsert(
      validBody({ clickhouseSettings: { distributed_foreground_insert: 1 } }),
      deps,
    );

    expect(calls).toHaveLength(1);
    expect(calls[0]!.clickhouseSettings).toEqual({
      distributed_foreground_insert: 1,
      wait_for_async_insert: 1,
    });

    const explicit: ReturnType<typeof makeDeps> = makeDeps({
      waitForAsyncInsert: true,
    });
    await handleWriterInsert(
      validBody({ clickhouseSettings: { wait_for_async_insert: 0 } }),
      explicit.deps,
    );
    expect(explicit.calls[0]!.clickhouseSettings).toEqual({
      wait_for_async_insert: 0,
    });

    const disabled: ReturnType<typeof makeDeps> = makeDeps({
      waitForAsyncInsert: false,
    });
    await handleWriterInsert(validBody(), disabled.deps);
    expect(disabled.calls[0]!.clickhouseSettings).toEqual({
      wait_for_async_insert: 0,
    });
  });

  test("empty rows short-circuit to 200 without submitting", async () => {
    const { deps, calls } = makeDeps();
    const outcome: WriterInsertOutcome = await handleWriterInsert(
      validBody({ rows: [] }),
      deps,
    );
    expect(outcome.statusCode).toBe(200);
    expect(outcome.body).toEqual({ rowsAccepted: 0 });
    expect(calls).toHaveLength(0);
  });

  test("400 on malformed body", async () => {
    const { deps } = makeDeps();
    const outcome: WriterInsertOutcome = await handleWriterInsert(
      { nope: true },
      deps,
    );
    expect(outcome.statusCode).toBe(400);
  });

  test("503 on unknown table (retryable — rolling-upgrade version skew must self-heal)", async () => {
    const { deps, calls } = makeDeps();
    const outcome: WriterInsertOutcome = await handleWriterInsert(
      validBody({ tableName: "NoSuchTable" }),
      deps,
    );
    expect(outcome.statusCode).toBe(503);
    expect(String(outcome.body["message"])).toContain("NoSuchTable");
    expect(calls).toHaveLength(0);
  });

  test("503 when this pod itself forwards to a remote writer (loop guard)", async () => {
    const { deps, calls } = makeDeps({ forwardingEnabled: true });
    const outcome: WriterInsertOutcome = await handleWriterInsert(
      validBody(),
      deps,
    );
    expect(outcome.statusCode).toBe(503);
    expect(calls).toHaveLength(0);
  });

  test("503 when the flush fails on a still-transient error (caller retries)", async () => {
    const flushed: Promise<void> = Promise.reject(
      new FanInInsertError({
        tableName: "LogTable",
        attempts: 6,
        cause: new TransientInsertError("202 after all retries"),
      }),
    );
    flushed.catch(() => {
      // pre-observed
    });
    const { deps } = makeDeps({ flushed });
    const outcome: WriterInsertOutcome = await handleWriterInsert(
      validBody(),
      deps,
    );
    expect(outcome.statusCode).toBe(503);
  });

  test("500 when the flush fails definitively", async () => {
    const flushed: Promise<void> = Promise.reject(
      new FanInInsertError({
        tableName: "LogTable",
        attempts: 1,
        cause: new Error("schema mismatch"),
      }),
    );
    flushed.catch(() => {
      // pre-observed
    });
    const { deps } = makeDeps({ flushed });
    const outcome: WriterInsertOutcome = await handleWriterInsert(
      validBody(),
      deps,
    );
    expect(outcome.statusCode).toBe(500);
    expect(String(outcome.body["message"])).toContain("schema mismatch");
  });
});

describe("createTableTargetResolver", () => {
  test("resolves by exact table name and returns undefined otherwise", () => {
    const resolver: TableTargetResolver = createTableTargetResolver([
      makeTarget("A"),
      makeTarget("B"),
    ]);
    expect(resolver("A")?.model.tableName).toBe("A");
    expect(resolver("B")?.model.tableName).toBe("B");
    expect(resolver("C")).toBeUndefined();
  });
});

describe("cross-worker batch coalescing through a real TelemetryFanInWriter", () => {
  test("multiple concurrent worker POSTs for the same table merge into one ClickHouse INSERT", async () => {
    const inserts: Array<{
      rows: Array<JSONObject>;
      dedupToken: string | undefined;
      clickhouseSettings: ClickHouseSettings | undefined;
    }> = [];

    const target: FanInInsertTarget = {
      model: { tableName: "LogTable" },
      insertJsonRows: async (
        rows: Array<JSONObject>,
        options?: {
          dedupToken?: string | undefined;
          clickhouseSettings?: ClickHouseSettings | undefined;
        },
      ): Promise<void> => {
        inserts.push({
          rows,
          dedupToken: options?.dedupToken,
          clickhouseSettings: options?.clickhouseSettings,
        });
      },
    };

    const writer: TelemetryFanInWriter = new TelemetryFanInWriter({
      maxBatchRows: 10,
      maxWaitMs: 60_000,
      maxConcurrentInserts: 4,
      maxPendingRows: 1000,
      retryMaxAttempts: 2,
      retryBaseDelayMs: 1,
      retryMaxDelayMs: 2,
      sleep: async (): Promise<void> => {},
    });

    const deps: WriterInsertDeps = {
      resolveTarget: createTableTargetResolver([target]),
      forwardingEnabled: false,
      waitForAsyncInsert: true,
      submit: (
        insertTarget: FanInInsertTarget,
        rows: Array<JSONObject>,
        options: {
          dedupToken: string;
          clickhouseSettings?: ClickHouseSettings | undefined;
          coalesce?: boolean | undefined;
          due?: boolean | undefined;
        },
      ): Promise<FanInSubmitResult> => {
        return writer.submit(insertTarget, rows, options);
      },
      submitLines: (
        insertTarget: FanInInsertTarget,
        lines: InsertLines,
        options: WriterSubmitOptions,
      ): Promise<FanInSubmitResult> => {
        return writer.submitLines(insertTarget, lines, options);
      },
    };

    /*
     * 5 distinct workers each POST 2 rows under their own dedup tokens.
     * Total = 10 rows == maxBatchRows -> flushes immediately as ONE ClickHouse
     * INSERT instead of 5 separate statements.
     */
    const outcomes: Array<WriterInsertOutcome> = await Promise.all([
      handleWriterInsert(
        {
          tableName: "LogTable",
          rows: [{ seq: 0 }, { seq: 1 }],
          dedupToken: "worker-1:LogTable:0",
        },
        deps,
      ),
      handleWriterInsert(
        {
          tableName: "LogTable",
          rows: [{ seq: 2 }, { seq: 3 }],
          dedupToken: "worker-2:LogTable:0",
        },
        deps,
      ),
      handleWriterInsert(
        {
          tableName: "LogTable",
          rows: [{ seq: 4 }, { seq: 5 }],
          dedupToken: "worker-3:LogTable:0",
        },
        deps,
      ),
      handleWriterInsert(
        {
          tableName: "LogTable",
          rows: [{ seq: 6 }, { seq: 7 }],
          dedupToken: "worker-4:LogTable:0",
        },
        deps,
      ),
      handleWriterInsert(
        {
          tableName: "LogTable",
          rows: [{ seq: 8 }, { seq: 9 }],
          dedupToken: "worker-5:LogTable:0",
        },
        deps,
      ),
    ]);

    expect(outcomes).toEqual([
      { statusCode: 200, body: { rowsAccepted: 2 } },
      { statusCode: 200, body: { rowsAccepted: 2 } },
      { statusCode: 200, body: { rowsAccepted: 2 } },
      { statusCode: 200, body: { rowsAccepted: 2 } },
      { statusCode: 200, body: { rowsAccepted: 2 } },
    ]);

    expect(inserts).toHaveLength(1);
    expect(
      inserts[0]!.rows.map((row: JSONObject) => {
        return row["seq"];
      }),
    ).toEqual([0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
    expect(inserts[0]!.dedupToken).toMatch(/^fanin:LogTable:/);
    expect(inserts[0]!.clickhouseSettings).toEqual({
      async_insert: 1,
      wait_for_async_insert: 1,
    });
  });

  test("incompatible ClickHouse settings stay in separate inserts while compatible ones coalesce", async () => {
    const inserts: Array<{
      rows: Array<JSONObject>;
      dedupToken: string | undefined;
      clickhouseSettings: ClickHouseSettings | undefined;
    }> = [];

    const target: FanInInsertTarget = {
      model: { tableName: "MetricTable" },
      insertJsonRows: async (
        rows: Array<JSONObject>,
        options?: {
          dedupToken?: string | undefined;
          clickhouseSettings?: ClickHouseSettings | undefined;
        },
      ): Promise<void> => {
        inserts.push({
          rows,
          dedupToken: options?.dedupToken,
          clickhouseSettings: options?.clickhouseSettings,
        });
      },
    };

    const writer: TelemetryFanInWriter = new TelemetryFanInWriter({
      maxBatchRows: 6,
      maxWaitMs: 60_000,
      maxConcurrentInserts: 4,
      maxPendingRows: 1000,
      retryMaxAttempts: 1,
      retryBaseDelayMs: 1,
      retryMaxDelayMs: 1,
      sleep: async (): Promise<void> => {},
    });

    const deps: WriterInsertDeps = {
      resolveTarget: createTableTargetResolver([target]),
      forwardingEnabled: false,
      submit: (
        insertTarget: FanInInsertTarget,
        rows: Array<JSONObject>,
        options: {
          dedupToken: string;
          clickhouseSettings?: ClickHouseSettings | undefined;
          coalesce?: boolean | undefined;
          due?: boolean | undefined;
        },
      ): Promise<FanInSubmitResult> => {
        return writer.submit(insertTarget, rows, options);
      },
      submitLines: (
        insertTarget: FanInInsertTarget,
        lines: InsertLines,
        options: WriterSubmitOptions,
      ): Promise<FanInSubmitResult> => {
        return writer.submitLines(insertTarget, lines, options);
      },
    };

    const outcomes: Array<WriterInsertOutcome> = await Promise.all([
      handleWriterInsert(
        {
          tableName: "MetricTable",
          rows: [{ seq: 0 }, { seq: 1 }],
          dedupToken: "w1:MetricTable",
          clickhouseSettings: { distributed_foreground_insert: 1 },
        },
        deps,
      ),
      handleWriterInsert(
        {
          tableName: "MetricTable",
          rows: [{ seq: 2 }],
          dedupToken: "sync-change:1",
          clickhouseSettings: { async_insert: 0 },
        },
        deps,
      ),
      handleWriterInsert(
        {
          tableName: "MetricTable",
          rows: [{ seq: 3 }, { seq: 4 }],
          dedupToken: "w2:MetricTable",
          clickhouseSettings: { distributed_foreground_insert: 1 },
        },
        deps,
      ),
      handleWriterInsert(
        {
          tableName: "MetricTable",
          rows: [{ seq: 5 }],
          dedupToken: "w3:MetricTable",
          clickhouseSettings: { max_execution_time: 30 },
        },
        deps,
      ),
    ]);

    expect(
      outcomes.every((o: WriterInsertOutcome) => {
        return o.statusCode === 200;
      }),
    ).toBe(true);

    /*
     * Three ClickHouse INSERTs for four worker POSTs:
     * 1) the explicit async_insert=0 submission alone under "sync-change:1",
     * 2) w1 + w2 merged (both distributed_foreground_insert=1),
     * 3) w3 alone (max_execution_time=30).
     */
    expect(inserts).toHaveLength(3);
    expect(inserts[0]!.dedupToken).toBe("sync-change:1");
    expect(inserts[0]!.clickhouseSettings).toEqual({ async_insert: 0 });
    expect(inserts[0]!.rows).toEqual([{ seq: 2 }]);

    expect(inserts[1]!.dedupToken).toMatch(/^fanin:MetricTable:/);
    expect(inserts[1]!.clickhouseSettings).toEqual({
      async_insert: 1,
      distributed_foreground_insert: 1,
    });
    expect(inserts[1]!.rows).toEqual([
      { seq: 0 },
      { seq: 1 },
      { seq: 3 },
      { seq: 4 },
    ]);

    expect(inserts[2]!.dedupToken).toBe("w3:MetricTable");
    expect(inserts[2]!.clickhouseSettings).toEqual({
      async_insert: 1,
      max_execution_time: 30,
    });
    expect(inserts[2]!.rows).toEqual([{ seq: 5 }]);
  });

  test("a failed merged insert returns 503 to every worker in the coalesced batch so each retries", async () => {
    const target: FanInInsertTarget = {
      model: { tableName: "LogTable" },
      insertJsonRows: async (): Promise<void> => {
        throw new TransientInsertError("ClickHouse overloaded");
      },
    };

    const writer: TelemetryFanInWriter = new TelemetryFanInWriter({
      maxBatchRows: 4,
      maxWaitMs: 60_000,
      maxConcurrentInserts: 2,
      maxPendingRows: 1000,
      retryMaxAttempts: 2,
      retryBaseDelayMs: 1,
      retryMaxDelayMs: 1,
      sleep: async (): Promise<void> => {},
    });

    const deps: WriterInsertDeps = {
      resolveTarget: createTableTargetResolver([target]),
      forwardingEnabled: false,
      submit: (
        insertTarget: FanInInsertTarget,
        rows: Array<JSONObject>,
        options: {
          dedupToken: string;
          clickhouseSettings?: ClickHouseSettings | undefined;
          coalesce?: boolean | undefined;
          due?: boolean | undefined;
        },
      ): Promise<FanInSubmitResult> => {
        return writer.submit(insertTarget, rows, options);
      },
      submitLines: (
        insertTarget: FanInInsertTarget,
        lines: InsertLines,
        options: WriterSubmitOptions,
      ): Promise<FanInSubmitResult> => {
        return writer.submitLines(insertTarget, lines, options);
      },
    };

    const [a, b]: [WriterInsertOutcome, WriterInsertOutcome] =
      await Promise.all([
        handleWriterInsert(
          {
            tableName: "LogTable",
            rows: [{ seq: 0 }, { seq: 1 }],
            dedupToken: "w1:LogTable",
          },
          deps,
        ),
        handleWriterInsert(
          {
            tableName: "LogTable",
            rows: [{ seq: 2 }, { seq: 3 }],
            dedupToken: "w2:LogTable",
          },
          deps,
        ),
      ]);

    expect(a.statusCode).toBe(503);
    expect(b.statusCode).toBe(503);
  });
});

/*
 * ---------------------------------------------------------------------------
 * NDJSON INSERTS: READ AT THE FIRST LINE, HANDED ON AS THEY CAME (#12220).
 * ---------------------------------------------------------------------------
 */

// An NDJSON insert, as a worker posts it (TelemetryWriterClient).
function ndjsonBody(data: {
  rows: Array<JSONObject>;
  tableName?: string;
  dedupToken?: string;
  rowCount?: number;
  clickhouseSettings?: ClickHouseSettings | undefined;
}): Buffer {
  return Buffer.concat([
    encodeWriterNdjsonHeader({
      tableName: data.tableName ?? "LogTable",
      dedupToken: data.dedupToken ?? "job-1:LogTable:0",
      rowCount: data.rowCount ?? data.rows.length,
      clickhouseSettings: data.clickhouseSettings,
    }),
    ...JsonEachRowBody.encode(data.rows),
  ]);
}

function parsedNdjson(body: Uint8Array): TelemetryWriterLinesInsertRequest {
  const parsed: TelemetryWriterLinesInsertRequest | { error: string } =
    parseWriterNdjsonInsertRequest(body);

  if ("error" in parsed) {
    throw new Error(parsed.error);
  }

  return parsed;
}

function ndjsonError(body: string | Buffer): string | null {
  const parsed: TelemetryWriterLinesInsertRequest | { error: string } =
    parseWriterNdjsonInsertRequest(
      typeof body === "string" ? Buffer.from(body, "utf-8") : body,
    );

  return "error" in parsed ? parsed.error : null;
}

const AWKWARD_ROWS: Array<JSONObject> = [
  { seq: 0, body: "naïve café 日本語 🚀", nested: { list: [1, "two", null] } },
  { seq: 1, body: 'quotes " \\ and\nline breaks', 10: "ten", 2: "two" },
  { seq: 2, body: "\ud800 lone surrogate", ratio: 0.1 + 0.2, zero: -0 },
];

describe("parseWriterNdjsonInsertRequest (#12220)", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("reads the first line alone, and hands the rows on as the bytes they came as", () => {
    const body: Buffer = ndjsonBody({
      rows: AWKWARD_ROWS,
      clickhouseSettings: { async_insert: 1, max_execution_time: 30 },
    });
    const parseSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(JSON, "parse");

    const parsed: TelemetryWriterLinesInsertRequest = parsedNdjson(body);

    // JSON.parse read the first line, and no row.
    expect(parseSpy).toHaveBeenCalledTimes(1);
    expect(parsed.tableName).toBe("LogTable");
    expect(parsed.dedupToken).toBe("job-1:LogTable:0");
    expect(parsed.clickhouseSettings).toEqual({
      async_insert: 1,
      max_execution_time: 30,
    });
    expect(parsed.lines.rowCount).toBe(3);
    expect(
      Buffer.concat(parsed.lines.chunks).equals(
        Buffer.concat(JsonEachRowBody.encode(AWKWARD_ROWS)),
      ),
    ).toBe(true);
    expect(parsed.lines.byteLength).toBe(
      Buffer.concat(JsonEachRowBody.encode(AWKWARD_ROWS)).byteLength,
    );
    // A view of the body the request read, not a copy of it.
    expect(parsed.lines.chunks[0]!.buffer).toBe(body.buffer);
  });

  test("a Uint8Array is read as a Buffer is, and no settings is none", () => {
    const body: Buffer = ndjsonBody({ rows: [{ a: 1 }] });
    const parsed: TelemetryWriterLinesInsertRequest = parsedNdjson(
      new Uint8Array(body),
    );

    expect(parsed.clickhouseSettings).toBeUndefined();
    expect(Buffer.concat(parsed.lines.chunks).toString()).toBe('{"a":1}\n');
  });

  test("an insert of no rows is its first line alone", () => {
    const parsed: TelemetryWriterLinesInsertRequest = parsedNdjson(
      ndjsonBody({ rows: [] }),
    );

    expect(parsed.lines).toEqual({ chunks: [], rowCount: 0, byteLength: 0 });
  });

  test("refuses a body with no first line, or a first line past 64 KiB", () => {
    const opening: string =
      "An NDJSON insert opens with a line of JSON naming its tableName, dedupToken and rowCount.";

    expect(ndjsonError("")).toBe(opening);
    expect(
      ndjsonError('{"tableName":"LogTable","dedupToken":"t","rowCount":0}'),
    ).toBe(opening);

    const longHeader: string = JSON.stringify({
      tableName: "LogTable",
      dedupToken: "t".repeat(MAX_WRITER_NDJSON_HEADER_BYTES),
      rowCount: 1,
    });
    expect(ndjsonError(`${longHeader}\n{"a":1}\n`)).toBe(opening);

    // Just within it is read.
    const header: string = JSON.stringify({
      tableName: "LogTable",
      dedupToken: "t",
      rowCount: 1,
    });
    const padded: string = header.replace(
      '"rowCount"',
      `${" ".repeat(MAX_WRITER_NDJSON_HEADER_BYTES - header.length)}"rowCount"`,
    );
    expect(Buffer.byteLength(padded)).toBe(MAX_WRITER_NDJSON_HEADER_BYTES);
    expect(ndjsonError(`${padded}\n{"a":1}\n`)).toBeNull();
  });

  test("refuses a first line that is not a JSON object naming its table, token and rows' count", () => {
    const object: string =
      "The first line of an NDJSON insert must be a JSON object.";
    const count: string = "rowCount must be the number of rows that follow.";
    const line: (header: JSONObject) => string = (
      header: JSONObject,
    ): string => {
      return `${JSON.stringify(header)}\n{"a":1}\n`;
    };

    expect(ndjsonError('not json\n{"a":1}\n')).toBe(object);
    expect(ndjsonError('[1]\n{"a":1}\n')).toBe(object);
    expect(ndjsonError('null\n{"a":1}\n')).toBe(object);
    expect(ndjsonError('"LogTable"\n{"a":1}\n')).toBe(object);

    expect(ndjsonError(line({ dedupToken: "t", rowCount: 1 }))).toBe(
      "tableName must be a non-empty string.",
    );
    expect(
      ndjsonError(line({ tableName: "  ", dedupToken: "t", rowCount: 1 })),
    ).toBe("tableName must be a non-empty string.");
    expect(ndjsonError(line({ tableName: "LogTable", rowCount: 1 }))).toBe(
      "dedupToken must be a non-empty string.",
    );
    expect(
      ndjsonError(line({ tableName: "LogTable", dedupToken: 7, rowCount: 1 })),
    ).toBe("dedupToken must be a non-empty string.");

    for (const rowCount of [undefined, -1, 1.5, "1", null, 2 ** 53]) {
      expect(
        ndjsonError(
          line({
            tableName: "LogTable",
            dedupToken: "t",
            ...(rowCount === undefined ? {} : { rowCount }),
          } as JSONObject),
        ),
      ).toBe(count);
    }

    for (const clickhouseSettings of [[], "x", null, 1]) {
      expect(
        ndjsonError(
          line({
            tableName: "LogTable",
            dedupToken: "t",
            rowCount: 1,
            clickhouseSettings,
          } as JSONObject),
        ),
      ).toBe("clickhouseSettings must be an object when present.");
    }
  });

  test("refuses rows its first line does not count, and lines that are not one JSON object each", () => {
    const rows: Array<JSONObject> = [{ a: 1 }, { b: 2 }];

    expect(ndjsonError(ndjsonBody({ rows, rowCount: 3 }))).toBe(
      "The body holds 2 rows; its header counts 3.",
    );
    expect(ndjsonError(ndjsonBody({ rows, rowCount: 1 }))).toBe(
      "The body holds more rows than the 1 its header counts.",
    );

    const header: string = JSON.stringify({
      tableName: "LogTable",
      dedupToken: "t",
      rowCount: 2,
    });

    expect(ndjsonError(`${header}\n{"a":1}\n{"b":2}`)).toBe(
      "Row 2 does not end in a line feed.",
    );
    expect(ndjsonError(`${header}\n{"a":1}\n[2]\n`)).toBe(
      "Row 2 is not a JSON object on a line of its own.",
    );
    expect(ndjsonError(`${header}\n\n{"a":1}\n`)).toBe(
      "Row 1 is not a JSON object on a line of its own.",
    );
    expect(ndjsonError(`${header}\r\n{"a":1}\n{"b":2}\n`)).toBeNull();
  });

  test("only the framing is read: JSON ClickHouse would refuse inside a line is ClickHouse's to refuse", () => {
    const header: string = JSON.stringify({
      tableName: "LogTable",
      dedupToken: "t",
      rowCount: 2,
    });

    const parsed: TelemetryWriterLinesInsertRequest = parsedNdjson(
      Buffer.from(`${header}\n{"a":1}\n{"b":}\n`),
    );

    expect(parsed.lines.rowCount).toBe(2);
  });
});

describe("handleParsedWriterInsert: an NDJSON insert's lines (#12220)", () => {
  test("200 once the lines land; token, settings and coalescing as for the envelope, and no row parsed", async () => {
    const { deps, calls, linesCalls } = makeDeps();
    const parsed: TelemetryWriterLinesInsertRequest = parsedNdjson(
      ndjsonBody({
        rows: AWKWARD_ROWS,
        clickhouseSettings: { async_insert: 1 },
      }),
    );

    const outcome: WriterInsertOutcome = await handleParsedWriterInsert(
      parsed,
      deps,
    );

    expect(outcome).toEqual({ statusCode: 200, body: { rowsAccepted: 3 } });
    expect(calls).toHaveLength(0);
    expect(linesCalls).toHaveLength(1);
    expect(linesCalls[0]!.tableName).toBe("LogTable");
    expect(linesCalls[0]!.lines).toBe(parsed.lines);
    expect(linesCalls[0]!.options).toEqual({
      dedupToken: "job-1:LogTable:0",
      clickhouseSettings: { async_insert: 1 },
      coalesce: true,
    });
  });

  test("the envelope and NDJSON of the same rows are submitted alike", async () => {
    for (const clickhouseSettings of [
      undefined,
      { async_insert: 0 },
      { distributed_foreground_insert: 1 },
      { wait_for_async_insert: 0 },
    ] as Array<ClickHouseSettings | undefined>) {
      for (const waitForAsyncInsert of [undefined, true, false]) {
        const json: ReturnType<typeof makeDeps> = makeDeps({
          waitForAsyncInsert,
        });
        const ndjson: ReturnType<typeof makeDeps> = makeDeps({
          waitForAsyncInsert,
        });

        const jsonOutcome: WriterInsertOutcome = await handleWriterInsert(
          validBody({
            rows: AWKWARD_ROWS,
            ...(clickhouseSettings
              ? { clickhouseSettings: clickhouseSettings as JSONObject }
              : {}),
          }),
          json.deps,
        );
        const ndjsonOutcome: WriterInsertOutcome =
          await handleParsedWriterInsert(
            parsedNdjson(
              ndjsonBody({ rows: AWKWARD_ROWS, clickhouseSettings }),
            ),
            ndjson.deps,
          );

        expect(ndjsonOutcome).toEqual(jsonOutcome);
        expect(json.calls).toHaveLength(1);
        expect(ndjson.linesCalls).toHaveLength(1);
        expect(ndjson.linesCalls[0]!.options).toEqual({
          dedupToken: json.calls[0]!.dedupToken,
          clickhouseSettings: json.calls[0]!.clickhouseSettings,
          coalesce: json.calls[0]!.coalesce,
        });
        expect(
          Buffer.concat(ndjson.linesCalls[0]!.lines.chunks).equals(
            Buffer.concat(JsonEachRowBody.encode(json.calls[0]!.rows)),
          ),
        ).toBe(true);
      }
    }
  });

  test("400 for a body refused, 200 for no rows, and nothing submitted for either", async () => {
    const { deps, calls, linesCalls } = makeDeps();

    expect(
      await handleParsedWriterInsert(
        parseWriterNdjsonInsertRequest(Buffer.from('{"a":1}\n')),
        deps,
      ),
    ).toEqual({
      statusCode: 400,
      body: { message: "tableName must be a non-empty string." },
    });
    expect(
      await handleParsedWriterInsert(
        parsedNdjson(ndjsonBody({ rows: [] })),
        deps,
      ),
    ).toEqual({ statusCode: 200, body: { rowsAccepted: 0 } });

    expect(calls).toHaveLength(0);
    expect(linesCalls).toHaveLength(0);
  });

  test("503 for a table this writer does not know, and on a pod that forwards", async () => {
    const unknown: ReturnType<typeof makeDeps> = makeDeps();
    const unknownOutcome: WriterInsertOutcome = await handleParsedWriterInsert(
      parsedNdjson(ndjsonBody({ rows: [{ a: 1 }], tableName: "NoSuchTable" })),
      unknown.deps,
    );
    expect(unknownOutcome.statusCode).toBe(503);
    expect(String(unknownOutcome.body["message"])).toContain("NoSuchTable");

    const forwarding: ReturnType<typeof makeDeps> = makeDeps({
      forwardingEnabled: true,
    });
    expect(
      (
        await handleParsedWriterInsert(
          parsedNdjson(ndjsonBody({ rows: [{ a: 1 }] })),
          forwarding.deps,
        )
      ).statusCode,
    ).toBe(503);
    expect(
      (
        await handleParsedWriterInsert(
          { error: "a refused body" },
          forwarding.deps,
        )
      ).statusCode,
    ).toBe(503);

    expect(unknown.linesCalls).toHaveLength(0);
    expect(forwarding.linesCalls).toHaveLength(0);
  });

  test("503 when the lines' flush fails on a still-transient error, 500 when definitively", async () => {
    const transient: Promise<void> = Promise.reject(
      new FanInInsertError({
        tableName: "LogTable",
        attempts: 6,
        cause: new TransientInsertError("202 after all retries"),
      }),
    );
    transient.catch(() => {
      // pre-observed
    });
    const definitive: Promise<void> = Promise.reject(
      new FanInInsertError({
        tableName: "LogTable",
        attempts: 1,
        cause: Object.assign(new Error("Cannot parse input"), { code: "27" }),
      }),
    );
    definitive.catch(() => {
      // pre-observed
    });

    expect(
      (
        await handleParsedWriterInsert(
          parsedNdjson(ndjsonBody({ rows: [{ a: 1 }] })),
          makeDeps({ flushed: transient }).deps,
        )
      ).statusCode,
    ).toBe(503);

    const outcome: WriterInsertOutcome = await handleParsedWriterInsert(
      parsedNdjson(ndjsonBody({ rows: [{ a: 1 }] })),
      makeDeps({ flushed: definitive }).deps,
    );
    expect(outcome.statusCode).toBe(500);
    expect(String(outcome.body["message"])).toContain("Cannot parse input");
  });
});

describe("NDJSON and the envelope through a real TelemetryFanInWriter (#12220)", () => {
  type Insert = {
    kind: "rows" | "lines";
    body: Buffer;
    rowCount: number;
    dedupToken: string | undefined;
    clickhouseSettings: ClickHouseSettings | undefined;
  };

  // A table that records each insert's body, as ClickHouse would get it.
  function recordingTarget(data: {
    inserts: Array<Insert>;
    takesLines: boolean;
    refuse?: ((body: Buffer) => Error | null) | undefined;
  }): FanInInsertTarget {
    const record: (
      kind: "rows" | "lines",
      body: Buffer,
      rowCount: number,
      options?: {
        dedupToken?: string | undefined;
        clickhouseSettings?: ClickHouseSettings | undefined;
      },
    ) => void = (
      kind: "rows" | "lines",
      body: Buffer,
      rowCount: number,
      options?: {
        dedupToken?: string | undefined;
        clickhouseSettings?: ClickHouseSettings | undefined;
      },
    ): void => {
      data.inserts.push({
        kind,
        body,
        rowCount,
        dedupToken: options?.dedupToken,
        clickhouseSettings: options?.clickhouseSettings,
      });

      const refusal: Error | null = data.refuse ? data.refuse(body) : null;

      if (refusal) {
        throw refusal;
      }
    };

    return {
      model: { tableName: "LogTable" },
      insertJsonRows: async (
        rows: Array<JSONObject>,
        options?: {
          dedupToken?: string | undefined;
          clickhouseSettings?: ClickHouseSettings | undefined;
        },
      ): Promise<void> => {
        record(
          "rows",
          Buffer.concat(JsonEachRowBody.encode(rows)),
          rows.length,
          options,
        );
      },
      ...(data.takesLines
        ? {
            insertJsonEachRowLines: async (
              lines: JsonEachRowLines,
              options?: {
                dedupToken?: string | undefined;
                clickhouseSettings?: ClickHouseSettings | undefined;
              },
            ): Promise<void> => {
              record(
                "lines",
                Buffer.concat(lines.chunks),
                lines.rowCount,
                options,
              );
            },
          }
        : {}),
    };
  }

  function writerDeps(
    target: FanInInsertTarget,
    maxBatchRows: number,
  ): WriterInsertDeps {
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter({
      maxBatchRows,
      maxWaitMs: 60_000,
      maxConcurrentInserts: 4,
      maxPendingRows: 1000,
      retryMaxAttempts: 2,
      retryBaseDelayMs: 1,
      retryMaxDelayMs: 2,
      sleep: async (): Promise<void> => {},
    });

    return {
      resolveTarget: createTableTargetResolver([target]),
      forwardingEnabled: false,
      waitForAsyncInsert: true,
      submit: (
        insertTarget: FanInInsertTarget,
        rows: Array<JSONObject>,
        options: WriterSubmitOptions,
      ): Promise<FanInSubmitResult> => {
        return writer.submit(insertTarget, rows, options);
      },
      submitLines: (
        insertTarget: FanInInsertTarget,
        lines: InsertLines,
        options: WriterSubmitOptions,
      ): Promise<FanInSubmitResult> => {
        return writer.submitLines(insertTarget, lines, options);
      },
    };
  }

  // Five workers' posts of two rows each; `ndjson` says which post NDJSON.
  function postAll(
    deps: WriterInsertDeps,
    ndjson: Array<boolean>,
    rowsOf: (worker: number) => Array<JSONObject>,
  ): Promise<Array<WriterInsertOutcome>> {
    return Promise.all(
      ndjson.map((postsNdjson: boolean, worker: number) => {
        const rows: Array<JSONObject> = rowsOf(worker);
        const dedupToken: string = `worker-${worker}:LogTable:0`;

        return postsNdjson
          ? handleParsedWriterInsert(
              parseWriterNdjsonInsertRequest(ndjsonBody({ rows, dedupToken })),
              deps,
            )
          : handleWriterInsert(
              // The envelope as the writer's JSON.parse reads it.
              JSON.parse(
                JSON.stringify({ tableName: "LogTable", rows, dedupToken }),
              ),
              deps,
            );
      }),
    );
  }

  const rowsOfWorker: (worker: number) => Array<JSONObject> = (
    worker: number,
  ): Array<JSONObject> => {
    return [
      { ...AWKWARD_ROWS[worker % 3]!, worker, at: 0 },
      { ...AWKWARD_ROWS[(worker + 1) % 3]!, worker, at: 1 },
    ];
  };

  test("NDJSON and envelope posts coalesce into one insert, of the bytes the envelope alone got ClickHouse", async () => {
    const before: Array<Insert> = [];
    const beforeOutcomes: Array<WriterInsertOutcome> = await postAll(
      writerDeps(recordingTarget({ inserts: before, takesLines: true }), 10),
      [false, false, false, false, false],
      rowsOfWorker,
    );

    const after: Array<Insert> = [];
    const afterOutcomes: Array<WriterInsertOutcome> = await postAll(
      writerDeps(recordingTarget({ inserts: after, takesLines: true }), 10),
      [true, false, true, true, false],
      rowsOfWorker,
    );

    expect(afterOutcomes).toEqual(beforeOutcomes);
    expect(
      afterOutcomes.every((outcome: WriterInsertOutcome) => {
        return outcome.statusCode === 200;
      }),
    ).toBe(true);

    // The envelope alone: rows, as ever.
    expect(before).toHaveLength(1);
    expect(before[0]!.kind).toBe("rows");

    // With NDJSON in the batch, the lines go as they came, the rows beside them.
    expect(after).toHaveLength(1);
    expect(after[0]!.kind).toBe("lines");
    expect(after[0]!.rowCount).toBe(10);
    expect(after[0]!.body.equals(before[0]!.body)).toBe(true);
    expect(after[0]!.clickhouseSettings).toEqual(before[0]!.clickhouseSettings);
    expect(after[0]!.dedupToken).toMatch(/^fanin:LogTable:/);

    const allRows: Array<JSONObject> = [];
    for (let worker: number = 0; worker < 5; worker++) {
      allRows.push(...rowsOfWorker(worker));
    }
    expect(
      after[0]!.body.equals(Buffer.concat(JsonEachRowBody.encode(allRows))),
    ).toBe(true);
  });

  test("a table that inserts only rows gets an NDJSON post's rows parsed, and the same bytes", async () => {
    const inserts: Array<Insert> = [];
    const outcomes: Array<WriterInsertOutcome> = await postAll(
      writerDeps(recordingTarget({ inserts, takesLines: false }), 10),
      [true, true, false, true, true],
      rowsOfWorker,
    );

    expect(
      outcomes.every((outcome: WriterInsertOutcome) => {
        return outcome.statusCode === 200;
      }),
    ).toBe(true);
    expect(inserts).toHaveLength(1);
    expect(inserts[0]!.kind).toBe("rows");

    const allRows: Array<JSONObject> = [];
    for (let worker: number = 0; worker < 5; worker++) {
      allRows.push(...rowsOfWorker(worker));
    }
    expect(
      inserts[0]!.body.equals(Buffer.concat(JsonEachRowBody.encode(allRows))),
    ).toBe(true);
  });

  test("one worker's rows ClickHouse cannot read fail that worker alone: the others' rows still land", async () => {
    const inserts: Array<Insert> = [];
    const target: FanInInsertTarget = recordingTarget({
      inserts,
      takesLines: true,
      // ClickHouse's answer to a line it cannot parse: the whole insert refused.
      refuse: (body: Buffer): Error | null => {
        return body.includes('"poison"')
          ? Object.assign(
              new Error(
                "Cannot parse input: expected ',' before: '\"poison\"}': (at row 3)",
              ),
              { code: "27", type: "CANNOT_PARSE_INPUT_ASSERTION_FAILED" },
            )
          : null;
      },
    });

    const outcomes: Array<WriterInsertOutcome> = await postAll(
      writerDeps(target, 6),
      [true, true, true],
      (worker: number): Array<JSONObject> => {
        return worker === 1
          ? [
              { worker, at: 0 },
              { worker, at: 1, bad: "poison" },
            ]
          : rowsOfWorker(worker);
      },
    );

    expect(
      outcomes.map((outcome: WriterInsertOutcome) => {
        return outcome.statusCode;
      }),
    ).toEqual([200, 500, 200]);
    expect(String(outcomes[1]!.body["message"])).toContain(
      "Cannot parse input",
    );

    // The merged insert, refused; then each worker's on its own, under its own token.
    expect(
      inserts.map((insert: Insert) => {
        return [insert.rowCount, insert.dedupToken];
      }),
    ).toEqual([
      [6, expect.stringMatching(/^fanin:LogTable:/)],
      [2, "worker-0:LogTable:0"],
      [2, "worker-1:LogTable:0"],
      [2, "worker-2:LogTable:0"],
    ]);
    expect(
      inserts[1]!.body.equals(
        Buffer.concat(JsonEachRowBody.encode(rowsOfWorker(0))),
      ),
    ).toBe(true);
    expect(
      inserts[3]!.body.equals(
        Buffer.concat(JsonEachRowBody.encode(rowsOfWorker(2))),
      ),
    ).toBe(true);
  });
});

/*
 * ---------------------------------------------------------------------------
 * NDJSON INSERTS WITH THE COLUMNS NAMED ONCE (#12225).
 *
 * The first line says "format":"JSONCompactEachRowWithNames"; a line naming
 * the columns follows, then each row as a JSON array of its values. The
 * writer reads the first line and the names line, and hands the rows on as
 * they came. A writer older than this reads the names line as a row that is
 * no JSON object, and refuses the post: the worker then posts JSONEachRow
 * lines (TelemetryWriterClient).
 * ---------------------------------------------------------------------------
 */

const COMPACT_NAMES: Array<string> = ["seq", "body", "nested", "10", "2"];

// Rows with their columns named once, as a worker posts them.
function compactNdjsonBody(data: {
  rows: Array<JSONObject>;
  names?: Array<string>;
  dedupToken?: string;
  rowCount?: number;
  format?: string;
  clickhouseSettings?: ClickHouseSettings | undefined;
}): Buffer {
  const lines: JsonCompactEachRowLines =
    JsonCompactEachRowBody.encodeUnderNames(
      data.rows,
      data.names ?? COMPACT_NAMES,
      () => {
        return true;
      },
    )!;

  return Buffer.concat([
    encodeWriterNdjsonHeader({
      tableName: "LogTable",
      dedupToken: data.dedupToken ?? "job-1:LogTable:0",
      rowCount: data.rowCount ?? data.rows.length,
      clickhouseSettings: data.clickhouseSettings,
      format: data.format ?? "JSONCompactEachRowWithNames",
    }),
    lines.names,
    ...lines.chunks,
  ]);
}

const COMPACT_ROWS: Array<JSONObject> = [
  { seq: 0, body: "naïve café 日本語 🚀", nested: { list: [1, "two", null] } },
  { seq: 1, body: 'quotes " \\ and\nline breaks', 10: "ten", 2: "two" },
  { seq: 2, body: "\ud800 lone surrogate" },
];

function parsedCompact(
  body: Uint8Array,
  acceptsCompact: boolean = true,
): JsonCompactEachRowLines {
  const parsed: TelemetryWriterLinesInsertRequest | { error: string } =
    parseWriterNdjsonInsertRequest(body, { acceptsCompact });

  if ("error" in parsed) {
    throw new Error(parsed.error);
  }

  if (!isJsonCompactEachRowLines(parsed.lines)) {
    throw new Error("the rows were not read as compact lines");
  }

  return parsed.lines;
}

function compactError(
  body: string | Buffer,
  acceptsCompact: boolean = true,
): string | null {
  const parsed: TelemetryWriterLinesInsertRequest | { error: string } =
    parseWriterNdjsonInsertRequest(
      typeof body === "string" ? Buffer.from(body, "utf-8") : body,
      { acceptsCompact },
    );

  return "error" in parsed ? parsed.error : null;
}

const COMPACT_HEADER: string = JSON.stringify({
  tableName: "LogTable",
  dedupToken: "t",
  rowCount: 2,
  format: "JSONCompactEachRowWithNames",
});

describe("parseWriterNdjsonInsertRequest: rows with their columns named once (#12225)", () => {
  const savedCompact: string | undefined =
    process.env["CLICKHOUSE_INSERT_JSON_COMPACT"];

  afterEach(() => {
    jest.restoreAllMocks();
    if (savedCompact === undefined) {
      delete process.env["CLICKHOUSE_INSERT_JSON_COMPACT"];
    } else {
      process.env["CLICKHOUSE_INSERT_JSON_COMPACT"] = savedCompact;
    }
  });

  test("reads the first line and the names line, and hands the rows on as the bytes they came as", () => {
    const body: Buffer = compactNdjsonBody({
      rows: COMPACT_ROWS,
      clickhouseSettings: { async_insert: 1 },
    });
    const parseSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(JSON, "parse");

    const parsed: TelemetryWriterLinesInsertRequest | { error: string } =
      parseWriterNdjsonInsertRequest(body, { acceptsCompact: true });

    if ("error" in parsed) {
      throw new Error(parsed.error);
    }

    // The first line and the names line; no row.
    expect(parseSpy).toHaveBeenCalledTimes(2);
    expect(parsed.tableName).toBe("LogTable");
    expect(parsed.dedupToken).toBe("job-1:LogTable:0");
    expect(parsed.clickhouseSettings).toEqual({ async_insert: 1 });

    const lines: InsertLines = parsed.lines;
    expect(isJsonCompactEachRowLines(lines)).toBe(true);

    const encoded: JsonCompactEachRowLines =
      JsonCompactEachRowBody.encodeUnderNames(
        COMPACT_ROWS,
        COMPACT_NAMES,
        () => {
          return true;
        },
      )!;
    const compact: JsonCompactEachRowLines = lines as JsonCompactEachRowLines;

    expect(compact.names.equals(encoded.names)).toBe(true);
    expect(compact.rowCount).toBe(3);
    expect(compact.byteLength).toBe(encoded.byteLength);
    expect(
      Buffer.concat(compact.chunks).equals(Buffer.concat(encoded.chunks)),
    ).toBe(true);
    // Views of the body the request read, not copies of it.
    expect(compact.names.buffer).toBe(body.buffer);
    expect(compact.chunks[0]!.buffer).toBe(body.buffer);
  });

  test("a writer older than this - which reads no format - refuses the post at the names line", () => {
    const body: Buffer = compactNdjsonBody({ rows: COMPACT_ROWS });
    const headerEnd: number = body.indexOf(0x0a);
    const header: JSONObject = JSON.parse(
      body.toString("utf-8", 0, headerEnd),
    ) as JSONObject;

    // What the #12220 writer read: the same first line, its format unknown.
    delete header["format"];
    const asTheOlderWriterReadsIt: Buffer = Buffer.concat([
      Buffer.from(JSON.stringify(header)),
      body.subarray(headerEnd),
    ]);

    expect(compactError(asTheOlderWriterReadsIt)).toBe(
      "Row 1 is not a JSON object on a line of its own.",
    );
  });

  test("JSONEachRow said outright is read as ever, and a format it does not know is refused", () => {
    const lines: TelemetryWriterLinesInsertRequest | { error: string } =
      parseWriterNdjsonInsertRequest(
        Buffer.from(
          `${JSON.stringify({ tableName: "LogTable", dedupToken: "t", rowCount: 1, format: "JSONEachRow" })}\n{"a":1}\n`,
        ),
      );

    expect("error" in lines).toBe(false);
    expect(
      isJsonCompactEachRowLines(
        (lines as TelemetryWriterLinesInsertRequest).lines,
      ),
    ).toBe(false);

    for (const format of ["CSV", "jsoncompacteachrowwithnames", 1, null, {}]) {
      expect(
        compactError(
          `${JSON.stringify({ tableName: "LogTable", dedupToken: "t", rowCount: 1, format })}\n{"a":1}\n`,
        ),
      ).toBe(
        "format must be one of JSONEachRow, JSONCompactEachRowWithNames when present.",
      );
    }
  });

  test("a writer with compact inserts switched off refuses them, so the worker posts JSONEachRow lines", () => {
    const body: Buffer = compactNdjsonBody({ rows: COMPACT_ROWS });
    const refusal: string =
      "This writer takes no rows in JSONCompactEachRowWithNames (CLICKHOUSE_INSERT_JSON_COMPACT is false): post them as JSONEachRow lines.";

    expect(compactError(body, false)).toBe(refusal);

    // Read from CLICKHOUSE_INSERT_JSON_COMPACT when not said.
    process.env["CLICKHOUSE_INSERT_JSON_COMPACT"] = "false";
    const offParsed: TelemetryWriterLinesInsertRequest | { error: string } =
      parseWriterNdjsonInsertRequest(body);
    expect(offParsed).toEqual({ error: refusal });

    delete process.env["CLICKHOUSE_INSERT_JSON_COMPACT"];
    const onParsed: TelemetryWriterLinesInsertRequest | { error: string } =
      parseWriterNdjsonInsertRequest(body);
    expect("error" in onParsed).toBe(false);
  });

  test("refuses a names line that is missing, past 64 KiB, or not distinct non-empty column names", () => {
    const missing: string =
      "Rows in JSONCompactEachRowWithNames follow a line naming their columns.";
    const notNames: string =
      "The line naming the columns must be a JSON array of distinct, non-empty strings.";

    expect(compactError(`${COMPACT_HEADER}\n`)).toBe(missing);
    expect(compactError(`${COMPACT_HEADER}\n["a","b"]`)).toBe(missing);
    expect(
      compactError(
        `${COMPACT_HEADER}\n${JSON.stringify(["a".repeat(MAX_WRITER_NDJSON_HEADER_BYTES)])}\n[1]\n[2]\n`,
      ),
    ).toBe(missing);

    for (const names of [
      "not json",
      "{}",
      "[]",
      '"a"',
      "[1,2]",
      '["a",null]',
      '["a",""]',
      '["a","a"]',
      '[["a"]]',
    ]) {
      expect(compactError(`${COMPACT_HEADER}\n${names}\n[1]\n[2]\n`)).toBe(
        notNames,
      );
    }

    const read: JsonCompactEachRowLines = parsedCompact(
      Buffer.from(`${COMPACT_HEADER}\n["a"]\n[1]\n[2]\n`),
    );
    expect(read.names.toString("utf-8")).toBe('["a"]\n');
    expect(Buffer.concat(read.chunks).toString("utf-8")).toBe("[1]\n[2]\n");
    expect(read.rowCount).toBe(2);
    expect(read.byteLength).toBe(8);
  });

  test("refuses rows the first line does not count - the names line not counted - and lines that are not one JSON array each", () => {
    expect(
      compactError(compactNdjsonBody({ rows: COMPACT_ROWS, rowCount: 4 })),
    ).toBe("The body holds 3 rows; its header counts 4.");
    expect(
      compactError(compactNdjsonBody({ rows: COMPACT_ROWS, rowCount: 2 })),
    ).toBe("The body holds more rows than the 2 its header counts.");
    expect(compactError(`${COMPACT_HEADER}\n["a"]\n[1]\n{"a":2}\n`)).toBe(
      "Row 2 is not a JSON array on a line of its own.",
    );
    expect(compactError(`${COMPACT_HEADER}\n["a"]\n[1]\n[2]`)).toBe(
      "Row 2 does not end in a line feed.",
    );
    // Only the framing: a row of the wrong length is ClickHouse's to refuse.
    expect(compactError(`${COMPACT_HEADER}\n["a"]\n[1,2,3]\n[]\n`)).toBeNull();
  });
});

describe("compact posts through the writer (#12225)", () => {
  test("handleParsedWriterInsert hands the compact lines to submitLines as they came", async () => {
    const { deps, calls, linesCalls } = makeDeps();
    const parsed: TelemetryWriterLinesInsertRequest | { error: string } =
      parseWriterNdjsonInsertRequest(
        compactNdjsonBody({
          rows: COMPACT_ROWS,
          clickhouseSettings: { async_insert: 1 },
        }),
        { acceptsCompact: true },
      );

    const outcome: WriterInsertOutcome = await handleParsedWriterInsert(
      parsed,
      deps,
    );

    expect(outcome).toEqual({ statusCode: 200, body: { rowsAccepted: 3 } });
    expect(calls).toHaveLength(0);
    expect(linesCalls).toHaveLength(1);
    expect(linesCalls[0]!.lines).toBe(
      (parsed as TelemetryWriterLinesInsertRequest).lines,
    );
    expect(linesCalls[0]!.options).toEqual({
      dedupToken: "job-1:LogTable:0",
      clickhouseSettings: { async_insert: 1 },
      coalesce: true,
    });
  });

  test("workers' compact posts coalesce into one insert under their names line; JSONEachRow and envelope posts into one of their own", async () => {
    type Insert = { kind: string; body: Buffer; rowCount: number };
    const inserts: Array<Insert> = [];
    const target: FanInInsertTarget = {
      model: { tableName: "LogTable" },
      insertJsonRows: async (rows: Array<JSONObject>): Promise<void> => {
        inserts.push({
          kind: "rows",
          body: Buffer.concat(JsonEachRowBody.encode(rows)),
          rowCount: rows.length,
        });
      },
      insertJsonEachRowLines: async (
        lines: JsonEachRowLines,
      ): Promise<void> => {
        inserts.push({
          kind: "lines",
          body: Buffer.concat(lines.chunks),
          rowCount: lines.rowCount,
        });
      },
      insertJsonCompactLines: async (
        lines: JsonCompactEachRowLines,
      ): Promise<void> => {
        inserts.push({
          kind: "compact",
          body: Buffer.concat([lines.names, ...lines.chunks]),
          rowCount: lines.rowCount,
        });
      },
    };
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter({
      maxBatchRows: 12,
      maxWaitMs: 60_000,
      maxConcurrentInserts: 4,
      maxPendingRows: 1000,
      retryMaxAttempts: 2,
      retryBaseDelayMs: 1,
      retryMaxDelayMs: 2,
      sleep: async (): Promise<void> => {},
    });
    const deps: WriterInsertDeps = {
      resolveTarget: createTableTargetResolver([target]),
      forwardingEnabled: false,
      waitForAsyncInsert: true,
      submit: (
        insertTarget: FanInInsertTarget,
        rows: Array<JSONObject>,
        options: WriterSubmitOptions,
      ): Promise<FanInSubmitResult> => {
        return writer.submit(insertTarget, rows, options);
      },
      submitLines: (
        insertTarget: FanInInsertTarget,
        lines: InsertLines,
        options: WriterSubmitOptions,
      ): Promise<FanInSubmitResult> => {
        return writer.submitLines(insertTarget, lines, options);
      },
    };
    const rowsOf: (worker: number) => Array<JSONObject> = (
      worker: number,
    ): Array<JSONObject> => {
      return [
        { ...COMPACT_ROWS[worker % 3]!, seq: worker * 10 },
        { ...COMPACT_ROWS[(worker + 1) % 3]!, seq: worker * 10 + 1 },
      ];
    };

    // Six workers: four post compact rows, one NDJSON lines, one the envelope.
    const kinds: Array<string> = [
      "compact",
      "lines",
      "compact",
      "envelope",
      "compact",
      "compact",
    ];
    const outcomes: Array<WriterInsertOutcome> = await Promise.all(
      kinds.map((kind: string, worker: number) => {
        const rows: Array<JSONObject> = rowsOf(worker);
        const dedupToken: string = `worker-${worker}:LogTable:0`;

        if (kind === "compact") {
          return handleParsedWriterInsert(
            parseWriterNdjsonInsertRequest(
              compactNdjsonBody({ rows, dedupToken }),
              { acceptsCompact: true },
            ),
            deps,
          );
        }

        if (kind === "lines") {
          return handleParsedWriterInsert(
            parseWriterNdjsonInsertRequest(ndjsonBody({ rows, dedupToken })),
            deps,
          );
        }

        return handleWriterInsert(
          JSON.parse(
            JSON.stringify({ tableName: "LogTable", rows, dedupToken }),
          ),
          deps,
        );
      }),
    );

    expect(
      outcomes.map((outcome: WriterInsertOutcome) => {
        return outcome.statusCode;
      }),
    ).toEqual([200, 200, 200, 200, 200, 200]);

    expect(
      inserts.map((insert: Insert) => {
        return [insert.kind, insert.rowCount];
      }),
    ).toEqual([
      ["compact", 8],
      ["lines", 4],
    ]);

    const compactRows: Array<JSONObject> = [0, 2, 4, 5].flatMap(
      (worker: number) => {
        return rowsOf(worker);
      },
    );
    const expected: JsonCompactEachRowLines =
      JsonCompactEachRowBody.encodeUnderNames(
        compactRows,
        COMPACT_NAMES,
        () => {
          return true;
        },
      )!;
    expect(
      inserts[0]!.body.equals(
        Buffer.concat([expected.names, ...expected.chunks]),
      ),
    ).toBe(true);
    expect(
      inserts[1]!.body.equals(
        Buffer.concat(JsonEachRowBody.encode([...rowsOf(1), ...rowsOf(3)])),
      ),
    ).toBe(true);
  });
});
