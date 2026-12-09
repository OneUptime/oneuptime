import {
  FanInInsertError,
  FanInInsertTarget,
  FanInSubmitResult,
  FanInWriterOptions,
  TelemetryFanInWriter,
  TransientInsertError,
  isRetryableInsertError,
  pushObservedAck,
  readAsyncInsertBufferSettingsFromEnv,
  readFanInWriterOptionsFromEnv,
  DEFAULT_ASYNC_INSERT_BUSY_TIMEOUT_MS,
  DEFAULT_ASYNC_INSERT_MAX_DATA_SIZE_BYTES,
  TOO_MANY_PARTITIONS_RETRY_MAX_PARTITIONS,
} from "../../../../Server/Utils/Telemetry/TelemetryFanInWriter";
import TelemetryInsertBackpressure from "../../../../Server/Utils/Telemetry/TelemetryInsertBackpressure";
import TelemetryInsertRefusals from "../../../../Server/Utils/Telemetry/TelemetryInsertRefusals";
import { JSONObject } from "../../../../Types/JSON";
import { ClickHouseError, type ClickHouseSettings } from "@clickhouse/client";
import { describe, expect, test } from "@jest/globals";

/*
 * The fan-in writer is the single funnel between telemetry ingest jobs and
 * ClickHouse. These tests exercise the real class with tiny limits, real
 * (short) timers, an injectable no-op backoff sleep, and a fully mocked
 * insert target — no ClickHouse involved.
 */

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

type InsertRowsOptions = {
  dedupToken?: string | undefined;
  clickhouseSettings?: ClickHouseSettings | undefined;
};

type InsertImpl = (
  rows: Array<JSONObject>,
  options?: InsertRowsOptions,
) => Promise<void>;

interface TestTarget extends FanInInsertTarget {
  insertJsonRows: jest.Mock;
}

function makeTarget(data?: {
  tableName?: string;
  impl?: InsertImpl;
}): TestTarget {
  const impl: InsertImpl =
    data?.impl ??
    (async (): Promise<void> => {
      // durable by default
    });
  return {
    model: { tableName: data?.tableName ?? "TestTable" },
    insertJsonRows: jest.fn(impl),
  };
}

function makeOptions(
  overrides?: Partial<FanInWriterOptions>,
): FanInWriterOptions {
  const defaults: FanInWriterOptions = {
    maxBatchRows: 10,
    maxWaitMs: 20,
    maxConcurrentInserts: 4,
    maxPendingRows: 1000,
    retryMaxAttempts: 3,
    retryBaseDelayMs: 1,
    retryMaxDelayMs: 2,
    sleep: async (): Promise<void> => {
      // no-op backoff so retry tests are instant
    },
  };
  return { ...defaults, ...overrides };
}

function makeRows(count: number, offset: number = 0): Array<JSONObject> {
  const rows: Array<JSONObject> = [];
  for (let i: number = 0; i < count; i++) {
    rows.push({ seq: offset + i });
  }
  return rows;
}

function rowSeqs(rows: Array<JSONObject>): Array<number> {
  return rows.map((row: JSONObject) => {
    return row["seq"] as number;
  });
}

/** Rows the mock received on call `callIndex`. */
function callRows(target: TestTarget, callIndex: number): Array<JSONObject> {
  return target.insertJsonRows.mock.calls[callIndex]![0] as Array<JSONObject>;
}

/** Options the mock received on call `callIndex`. */
function callOptions(target: TestTarget, callIndex: number): InsertRowsOptions {
  return target.insertJsonRows.mock.calls[callIndex]![1] as InsertRowsOptions;
}

type Deferred = {
  promise: Promise<void>;
  resolve: () => void;
  reject: (err: Error) => void;
};

function deferred(): Deferred {
  let resolveFn: () => void = () => {};
  let rejectFn: (err: Error) => void = () => {};
  const promise: Promise<void> = new Promise<void>(
    (resolve: () => void, reject: (err: Error) => void) => {
      resolveFn = resolve;
      rejectFn = reject;
    },
  );
  return { promise, resolve: resolveFn, reject: rejectFn };
}

/** Real-timer sleep — the writer itself uses real setTimeout. */
function tick(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

/**
 * True if the promise is still unsettled after `ms` of real time.
 * Also swallows rejections so unhandled-rejection warnings never fire.
 */
async function stillPendingAfter(
  promise: Promise<unknown>,
  ms: number,
): Promise<boolean> {
  let pending: boolean = true;
  const mark: () => void = () => {
    pending = false;
  };
  promise.then(mark, mark);
  await tick(ms);
  return pending;
}

/** Await a promise that MUST reject; returns the rejection error. */
function captureRejection(promise: Promise<void>): Promise<Error> {
  return promise.then(
    () => {
      throw new Error("Expected the promise to reject, but it resolved.");
    },
    (err: Error) => {
      return err;
    },
  );
}

function clickHouseError(code: string, message?: string): ClickHouseError {
  return new ClickHouseError({
    message: message ?? `simulated server error with code ${code}`,
    code,
    type: "SIMULATED",
  });
}

/** Insert impl that fails `failures` times with `err`, then succeeds. */
function failNTimesImpl(failures: number, err: Error): InsertImpl {
  let calls: number = 0;
  return async (): Promise<void> => {
    calls++;
    if (calls <= failures) {
      throw err;
    }
  };
}

describe("TelemetryFanInWriter", () => {
  describe("flush triggers", () => {
    test("size-triggered flush: reaching maxBatchRows inserts immediately without waiting maxWaitMs", async () => {
      const target: TestTarget = makeTarget();
      // maxWaitMs is huge on purpose: if the flush waited for the timer, the test would time out.
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({ maxBatchRows: 5, maxWaitMs: 60_000 }),
      );

      const startedAt: number = Date.now();
      const first: FanInSubmitResult = await writer.submit(target, makeRows(2));
      const second: FanInSubmitResult = await writer.submit(
        target,
        makeRows(3, 2),
      );

      await Promise.all([first.flushed, second.flushed]);

      expect(Date.now() - startedAt).toBeLessThan(2000);
      expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
      expect(rowSeqs(callRows(target, 0))).toEqual([0, 1, 2, 3, 4]);
      expect(writer.getStats()).toEqual({
        bufferedRows: 0,
        pendingRows: 0,
        activeInserts: 0,
      });
    });

    test("time-triggered flush: a below-threshold submission inserts after ~maxWaitMs", async () => {
      const target: TestTarget = makeTarget();
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({ maxBatchRows: 100, maxWaitMs: 25 }),
      );

      const startedAt: number = Date.now();
      const result: FanInSubmitResult = await writer.submit(
        target,
        makeRows(3),
      );

      // Below threshold: nothing dispatched yet.
      expect(target.insertJsonRows).not.toHaveBeenCalled();
      expect(writer.getStats().bufferedRows).toBe(3);

      await result.flushed;

      expect(Date.now() - startedAt).toBeGreaterThanOrEqual(20);
      expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
      expect(rowSeqs(callRows(target, 0))).toEqual([0, 1, 2]);
    });

    test("cross-submission batching: several small submissions collapse into one insert with all rows in order", async () => {
      const target: TestTarget = makeTarget();
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({ maxBatchRows: 100, maxWaitMs: 25 }),
      );

      const first: FanInSubmitResult = await writer.submit(target, makeRows(2));
      const second: FanInSubmitResult = await writer.submit(
        target,
        makeRows(3, 2),
      );
      const third: FanInSubmitResult = await writer.submit(
        target,
        makeRows(4, 5),
      );

      await Promise.all([first.flushed, second.flushed, third.flushed]);

      expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
      expect(rowSeqs(callRows(target, 0))).toEqual([0, 1, 2, 3, 4, 5, 6, 7, 8]);
    });

    test("a submission is never split: batch cut stops at maxBatchRows on submission boundaries", async () => {
      const target: TestTarget = makeTarget();
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({ maxBatchRows: 3, maxWaitMs: 15 }),
      );

      /*
       * 2 + 2 rows: the size trigger fires at 4 >= 3, but the second
       * submission does not fit in the first batch, so it flushes later
       * (via the timer) as its own batch.
       */
      const first: FanInSubmitResult = await writer.submit(target, makeRows(2));
      const second: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2, 2),
      );

      await Promise.all([first.flushed, second.flushed]);

      expect(target.insertJsonRows).toHaveBeenCalledTimes(2);
      expect(rowSeqs(callRows(target, 0))).toEqual([0, 1]);
      expect(rowSeqs(callRows(target, 1))).toEqual([2, 3]);
    });

    test("oversized single submission (rows > maxBatchRows) inserts as one batch", async () => {
      const target: TestTarget = makeTarget();
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({ maxBatchRows: 3, maxWaitMs: 60_000 }),
      );

      const result: FanInSubmitResult = await writer.submit(
        target,
        makeRows(8),
      );
      await result.flushed;

      expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
      expect(rowSeqs(callRows(target, 0))).toEqual([0, 1, 2, 3, 4, 5, 6, 7]);
    });

    test("per-table isolation: two targets with different tableNames never share an insert", async () => {
      const targetA: TestTarget = makeTarget({ tableName: "TableA" });
      const targetB: TestTarget = makeTarget({ tableName: "TableB" });
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({ maxBatchRows: 100, maxWaitMs: 60_000 }),
      );

      const fromA: FanInSubmitResult = await writer.submit(
        targetA,
        makeRows(3),
      );
      const fromB: FanInSubmitResult = await writer.submit(
        targetB,
        makeRows(2, 100),
      );

      await writer.flushAll();
      await Promise.all([fromA.flushed, fromB.flushed]);

      expect(targetA.insertJsonRows).toHaveBeenCalledTimes(1);
      expect(targetB.insertJsonRows).toHaveBeenCalledTimes(1);
      expect(rowSeqs(callRows(targetA, 0))).toEqual([0, 1, 2]);
      expect(rowSeqs(callRows(targetB, 0))).toEqual([100, 101]);

      const tokenA: string | undefined = callOptions(targetA, 0).dedupToken;
      const tokenB: string | undefined = callOptions(targetB, 0).dedupToken;
      expect(tokenA).toMatch(/^fanin:TableA:/);
      expect(tokenB).toMatch(/^fanin:TableB:/);
    });

    test("empty rows array: resolves immediately with zero insert calls", async () => {
      const target: TestTarget = makeTarget();
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions(),
      );

      const result: FanInSubmitResult = await writer.submit(target, []);
      await result.flushed;

      expect(target.insertJsonRows).not.toHaveBeenCalled();
      expect(writer.getStats()).toEqual({
        bufferedRows: 0,
        pendingRows: 0,
        activeInserts: 0,
      });
    });

    test("flushAll(): buffered below-threshold rows are flushed and awaited", async () => {
      const target: TestTarget = makeTarget();
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({ maxBatchRows: 100, maxWaitMs: 60_000 }),
      );

      const result: FanInSubmitResult = await writer.submit(
        target,
        makeRows(3),
      );
      expect(target.insertJsonRows).not.toHaveBeenCalled();

      await writer.flushAll();

      expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
      expect(rowSeqs(callRows(target, 0))).toEqual([0, 1, 2]);
      await result.flushed; // already settled — must not hang
      expect(writer.getStats()).toEqual({
        bufferedRows: 0,
        pendingRows: 0,
        activeInserts: 0,
      });
    });

    test("flushAll() with nothing buffered resolves immediately", async () => {
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions(),
      );
      await writer.flushAll();
      expect(writer.getStats()).toEqual({
        bufferedRows: 0,
        pendingRows: 0,
        activeInserts: 0,
      });
    });
  });

  describe("acks", () => {
    test("ack-after-flush: flushed stays pending until the insert resolves, then resolves", async () => {
      const gate: Deferred = deferred();
      const target: TestTarget = makeTarget({
        impl: (): Promise<void> => {
          return gate.promise;
        },
      });
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({ maxBatchRows: 2, maxWaitMs: 60_000 }),
      );

      const result: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2),
      );

      expect(await stillPendingAfter(result.flushed, 25)).toBe(true);
      expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
      expect(writer.getStats().activeInserts).toBe(1);
      // Rows are in flight, not buffered — but still count against the high-water mark.
      expect(writer.getStats().bufferedRows).toBe(0);
      expect(writer.getStats().pendingRows).toBe(2);

      gate.resolve();
      await result.flushed;
      await writer.flushAll();
      expect(writer.getStats().activeInserts).toBe(0);
      expect(writer.getStats().pendingRows).toBe(0);
    });

    test("a batch failure rejects exactly the submissions in that batch; a later submission still succeeds", async () => {
      let shouldFail: boolean = true;
      const target: TestTarget = makeTarget({
        impl: async (): Promise<void> => {
          if (shouldFail) {
            throw clickHouseError("60", "Table does not exist");
          }
        },
      });
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({ maxBatchRows: 4, maxWaitMs: 60_000 }),
      );

      const first: FanInSubmitResult = await writer.submit(target, makeRows(2));
      const second: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2, 2),
      );

      const [errFirst, errSecond]: [Error, Error] = await Promise.all([
        captureRejection(first.flushed),
        captureRejection(second.flushed),
      ]);

      expect(errFirst).toBeInstanceOf(FanInInsertError);
      expect(errFirst.name).toBe("FanInInsertError");
      expect(errFirst.message).toContain("TestTable");
      expect(errFirst.message).toContain("after 1 attempt(s)");
      expect(errFirst.message).toContain("Table does not exist");
      // Same batch → the very same error instance for every submission in it.
      expect(errSecond).toBe(errFirst);

      // The failed rows are gone from the pending count — no wedged capacity.
      expect(writer.getStats()).toEqual({
        bufferedRows: 0,
        pendingRows: 0,
        activeInserts: 0,
      });

      shouldFail = false;
      const third: FanInSubmitResult = await writer.submit(
        target,
        makeRows(4, 100),
      );
      await third.flushed;

      expect(target.insertJsonRows).toHaveBeenCalledTimes(2);
      expect(rowSeqs(callRows(target, 1))).toEqual([100, 101, 102, 103]);
    });
  });

  describe("retries", () => {
    test("ClickHouseError code 202 is retried with the SAME dedup token until success", async () => {
      const target: TestTarget = makeTarget({
        impl: failNTimesImpl(
          2,
          clickHouseError(
            "202",
            "Too many simultaneous queries. Maximum: 1000",
          ),
        ),
      });
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({
          maxBatchRows: 2,
          maxWaitMs: 60_000,
          retryMaxAttempts: 5,
        }),
      );

      const result: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2),
      );
      await result.flushed;

      expect(target.insertJsonRows).toHaveBeenCalledTimes(3);

      const tokens: Array<string | undefined> = [0, 1, 2].map(
        (callIndex: number) => {
          return callOptions(target, callIndex).dedupToken;
        },
      );
      expect(tokens[0]).toMatch(/^fanin:TestTable:/);
      expect(tokens[1]).toBe(tokens[0]);
      expect(tokens[2]).toBe(tokens[0]);

      // Every attempt re-sends the identical row set.
      expect(rowSeqs(callRows(target, 0))).toEqual([0, 1]);
      expect(rowSeqs(callRows(target, 1))).toEqual([0, 1]);
      expect(rowSeqs(callRows(target, 2))).toEqual([0, 1]);
    });

    test("retry exhaustion: always-202 rejects flushed with FanInInsertError after retryMaxAttempts calls", async () => {
      const target: TestTarget = makeTarget({
        impl: async (): Promise<void> => {
          throw clickHouseError("202");
        },
      });
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({
          maxBatchRows: 2,
          maxWaitMs: 60_000,
          retryMaxAttempts: 3,
        }),
      );

      const result: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2),
      );
      const err: Error = await captureRejection(result.flushed);

      expect(err).toBeInstanceOf(FanInInsertError);
      expect(err.message).toContain("after 3 attempt(s)");
      expect(target.insertJsonRows).toHaveBeenCalledTimes(3);
      expect(writer.getStats().pendingRows).toBe(0);
    });

    test("non-retryable ClickHouse code (60) fails after exactly 1 attempt", async () => {
      const target: TestTarget = makeTarget({
        impl: async (): Promise<void> => {
          throw clickHouseError("60", "Unknown table");
        },
      });
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({
          maxBatchRows: 2,
          maxWaitMs: 60_000,
          retryMaxAttempts: 5,
        }),
      );

      const result: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2),
      );
      const err: Error = await captureRejection(result.flushed);

      expect(err).toBeInstanceOf(FanInInsertError);
      expect(err.message).toContain("after 1 attempt(s)");
      expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
    });

    test("a plain error with no matching code or message fails after exactly 1 attempt", async () => {
      const target: TestTarget = makeTarget({
        impl: async (): Promise<void> => {
          throw new Error("schema mismatch: column type is wrong");
        },
      });
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({
          maxBatchRows: 2,
          maxWaitMs: 60_000,
          retryMaxAttempts: 5,
        }),
      );

      const result: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2),
      );
      const err: Error = await captureRejection(result.flushed);

      expect(err).toBeInstanceOf(FanInInsertError);
      expect(err.message).toContain("schema mismatch");
      expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
    });

    test("plain Error('Timeout error.') is retried", async () => {
      const target: TestTarget = makeTarget({
        impl: failNTimesImpl(1, new Error("Timeout error.")),
      });
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({ maxBatchRows: 2, maxWaitMs: 60_000 }),
      );

      const result: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2),
      );
      await result.flushed;

      expect(target.insertJsonRows).toHaveBeenCalledTimes(2);
    });

    test("Error with code ECONNRESET is retried", async () => {
      const socketError: Error = Object.assign(new Error("read ECONNRESET"), {
        code: "ECONNRESET",
      });
      const target: TestTarget = makeTarget({
        impl: failNTimesImpl(1, socketError),
      });
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({ maxBatchRows: 2, maxWaitMs: 60_000 }),
      );

      const result: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2),
      );
      await result.flushed;

      expect(target.insertJsonRows).toHaveBeenCalledTimes(2);
      // Retry reused the same dedup token.
      expect(callOptions(target, 1).dedupToken).toBe(
        callOptions(target, 0).dedupToken,
      );
    });
  });

  describe("concurrency and backpressure", () => {
    test("semaphore: with maxConcurrentInserts 1, two ready tables never insert concurrently", async () => {
      let active: number = 0;
      let maxActive: number = 0;
      let firstCall: boolean = true;
      const gate: Deferred = deferred();

      const impl: InsertImpl = async (): Promise<void> => {
        active++;
        maxActive = Math.max(maxActive, active);
        if (firstCall) {
          firstCall = false;
          await gate.promise; // slow first insert holds the only slot
        } else {
          await tick(5);
        }
        active--;
      };

      const targetA: TestTarget = makeTarget({ tableName: "TableA", impl });
      const targetB: TestTarget = makeTarget({ tableName: "TableB", impl });
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({
          maxBatchRows: 2,
          maxWaitMs: 60_000,
          maxConcurrentInserts: 1,
        }),
      );

      // Both tables hit the size trigger and are ready to insert simultaneously.
      const fromA: FanInSubmitResult = await writer.submit(
        targetA,
        makeRows(2),
      );
      const fromB: FanInSubmitResult = await writer.submit(
        targetB,
        makeRows(2),
      );

      await tick(25);
      expect(active).toBe(1);
      expect(targetA.insertJsonRows).toHaveBeenCalledTimes(1);
      expect(targetB.insertJsonRows).not.toHaveBeenCalled();
      expect(writer.getStats().activeInserts).toBe(1);

      gate.resolve();
      await Promise.all([fromA.flushed, fromB.flushed]);

      expect(maxActive).toBe(1);
      expect(targetB.insertJsonRows).toHaveBeenCalledTimes(1);
      expect(writer.getStats().activeInserts).toBe(0);
    });

    test("semaphore actually allows parallelism up to maxConcurrentInserts", async () => {
      let active: number = 0;
      let maxActive: number = 0;
      const gate: Deferred = deferred();

      const impl: InsertImpl = async (): Promise<void> => {
        active++;
        maxActive = Math.max(maxActive, active);
        await gate.promise;
        active--;
      };

      const targetA: TestTarget = makeTarget({ tableName: "TableA", impl });
      const targetB: TestTarget = makeTarget({ tableName: "TableB", impl });
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({
          maxBatchRows: 2,
          maxWaitMs: 60_000,
          maxConcurrentInserts: 2,
        }),
      );

      const fromA: FanInSubmitResult = await writer.submit(
        targetA,
        makeRows(2),
      );
      const fromB: FanInSubmitResult = await writer.submit(
        targetB,
        makeRows(2),
      );

      await tick(15);
      expect(maxActive).toBe(2);

      gate.resolve();
      await Promise.all([fromA.flushed, fromB.flushed]);
    });

    test("backpressure: submit() acceptance blocks at maxPendingRows and resumes after the insert completes", async () => {
      const gate: Deferred = deferred();
      let blockedOnce: boolean = false;
      const target: TestTarget = makeTarget({
        impl: async (): Promise<void> => {
          if (!blockedOnce) {
            blockedOnce = true;
            await gate.promise;
          }
        },
      });
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({
          maxBatchRows: 5,
          maxWaitMs: 10,
          maxPendingRows: 5,
        }),
      );

      // Fills the high-water mark exactly and dispatches into the blocked insert.
      const first: FanInSubmitResult = await writer.submit(target, makeRows(5));
      expect(writer.getStats().pendingRows).toBe(5);

      let accepted: boolean = false;
      const secondAcceptance: Promise<FanInSubmitResult> = writer
        .submit(target, makeRows(3, 100))
        .then((result: FanInSubmitResult) => {
          accepted = true;
          return result;
        });

      await tick(30);
      expect(accepted).toBe(false);
      expect(target.insertJsonRows).toHaveBeenCalledTimes(1);

      gate.resolve();
      const second: FanInSubmitResult = await secondAcceptance;
      expect(accepted).toBe(true);

      await first.flushed;
      await second.flushed;
      await writer.flushAll();

      expect(target.insertJsonRows).toHaveBeenCalledTimes(2);
      expect(rowSeqs(callRows(target, 1))).toEqual([100, 101, 102]);
      expect(writer.getStats()).toEqual({
        bufferedRows: 0,
        pendingRows: 0,
        activeInserts: 0,
      });
    });
  });

  describe("dedup tokens and settings", () => {
    test("two different batches get different dedup tokens with the fanin:<table>: prefix", async () => {
      const target: TestTarget = makeTarget();
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({ maxBatchRows: 3, maxWaitMs: 60_000 }),
      );

      const first: FanInSubmitResult = await writer.submit(target, makeRows(3));
      await first.flushed;
      const second: FanInSubmitResult = await writer.submit(
        target,
        makeRows(3, 3),
      );
      await second.flushed;

      expect(target.insertJsonRows).toHaveBeenCalledTimes(2);
      const tokenFirst: string | undefined = callOptions(target, 0).dedupToken;
      const tokenSecond: string | undefined = callOptions(target, 1).dedupToken;
      expect(tokenFirst).toMatch(/^fanin:TestTable:/);
      expect(tokenSecond).toMatch(/^fanin:TestTable:/);
      expect(tokenSecond).not.toBe(tokenFirst);
    });

    test("clickhouseSettings pass through to insertJsonRows", async () => {
      const target: TestTarget = makeTarget();
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({ maxBatchRows: 2, maxWaitMs: 60_000 }),
      );

      const settings: ClickHouseSettings = {
        async_insert: 1,
        wait_for_async_insert: 1,
      };
      const result: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2),
        { clickhouseSettings: settings },
      );
      await result.flushed;

      expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
      expect(callOptions(target, 0).clickhouseSettings).toEqual(settings);
    });

    test("a mixed batch applies the FIRST submission's clickhouseSettings", async () => {
      const target: TestTarget = makeTarget();
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({ maxBatchRows: 4, maxWaitMs: 60_000 }),
      );

      const settingsFirst: ClickHouseSettings = { async_insert: 1 };
      const settingsSecond: ClickHouseSettings = { async_insert: 0 };

      const first: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2),
        { clickhouseSettings: settingsFirst },
      );
      const second: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2, 2),
        { clickhouseSettings: settingsSecond },
      );
      await Promise.all([first.flushed, second.flushed]);

      expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
      expect(callOptions(target, 0).clickhouseSettings).toEqual(settingsFirst);
    });

    /*
     * 2026-11-27: every fan-in batch was larger than ClickHouse's 10 MiB
     * async-insert limit, so ClickHouse wrote each as a part of its own and
     * the parts a second grew with the number of workers until a partition
     * passed parts_to_throw_insert. The buffer limits go under every insert
     * the writer makes itself, so ClickHouse buffers them together.
     */
    test("insertClickhouseSettings lie under a direct insert's settings, and the submission's own win", async () => {
      const target: TestTarget = makeTarget();
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({
          maxBatchRows: 2,
          maxWaitMs: 60_000,
          insertClickhouseSettings: {
            async_insert_max_data_size: "104857600",
            async_insert_busy_timeout_ms: 1000,
          },
        }),
      );

      const result: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2),
        {
          clickhouseSettings: {
            distributed_foreground_insert: 1,
            async_insert_busy_timeout_ms: 300,
          },
        },
      );
      await result.flushed;

      expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
      expect(callOptions(target, 0).clickhouseSettings).toEqual({
        // Async, said outright: an async insert is sent without its token (#11536).
        async_insert: 1,
        async_insert_max_data_size: "104857600",
        async_insert_busy_timeout_ms: 300,
        distributed_foreground_insert: 1,
      });
    });

    test("a submission without settings of its own is inserted with insertClickhouseSettings alone", async () => {
      const target: TestTarget = makeTarget();
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({
          maxBatchRows: 2,
          maxWaitMs: 60_000,
          insertClickhouseSettings: { async_insert_busy_timeout_ms: 1000 },
        }),
      );

      const result: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2),
      );
      await result.flushed;

      expect(callOptions(target, 0).clickhouseSettings).toEqual({
        async_insert: 1,
        async_insert_busy_timeout_ms: 1000,
      });
    });

    test("every retry of a batch carries the same settings, so ClickHouse buffers it with the others", async () => {
      const target: TestTarget = makeTarget({
        impl: failNTimesImpl(1, clickHouseError("252", "Too many parts")),
      });
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({
          maxBatchRows: 2,
          maxWaitMs: 60_000,
          insertClickhouseSettings: { async_insert_busy_timeout_ms: 1000 },
        }),
      );

      const result: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2),
        { clickhouseSettings: { distributed_foreground_insert: 1 } },
      );
      await result.flushed;

      expect(target.insertJsonRows).toHaveBeenCalledTimes(2);
      expect(callOptions(target, 1).clickhouseSettings).toEqual(
        callOptions(target, 0).clickhouseSettings,
      );
      expect(callOptions(target, 1).dedupToken).toBe(
        callOptions(target, 0).dedupToken,
      );
    });

    /*
     * One table can receive tokened submissions (a worker's group, handed
     * on by the writer tier with its token) and untokened ones (every
     * telemetry job's, #11545) in the same flush window. Tokened
     * submissions keep a statement each; the untokened remainder collapses
     * into one minted-token statement.
     */
    test("mixed tokened/untokened batch: tokened submissions insert individually under their tokens, the untokened remainder merges under one minted token", async () => {
      const target: TestTarget = makeTarget();
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({ maxBatchRows: 8, maxWaitMs: 60_000 }),
      );

      const tokenedFirst: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2),
        { dedupToken: "job-a:TestTable:0" },
      );
      /*
       * TWO untokened submissions, not one: merging a single-element group is
       * indistinguishable from inserting it alone, so one would make the
       * "merges" half of this assertion vacuous — a regression to
       * one-statement-per-submission would still produce the same call count.
       */
      const untokenedFirst: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2, 2),
      );
      const untokenedSecond: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2, 4),
      );
      // Reaching maxBatchRows (8) cuts and dispatches the batch.
      const tokenedSecond: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2, 6),
        { dedupToken: "job-b:TestTable:0" },
      );

      await Promise.all([
        tokenedFirst.flushed,
        untokenedFirst.flushed,
        untokenedSecond.flushed,
        tokenedSecond.flushed,
      ]);

      /*
       * Exactly three statements for four submissions: each tokened
       * submission alone under its own token (in batch order), then BOTH
       * untokened submissions collapsed into one statement under a single
       * minted fanin: token.
       */
      expect(target.insertJsonRows).toHaveBeenCalledTimes(3);

      expect(callOptions(target, 0).dedupToken).toBe("job-a:TestTable:0");
      expect(rowSeqs(callRows(target, 0))).toEqual([0, 1]);

      expect(callOptions(target, 1).dedupToken).toBe("job-b:TestTable:0");
      expect(rowSeqs(callRows(target, 1))).toEqual([6, 7]);

      expect(callOptions(target, 2).dedupToken).toMatch(/^fanin:TestTable:/);
      expect(rowSeqs(callRows(target, 2))).toEqual([2, 3, 4, 5]);
    });

    test("mixed batch failure isolation: the merged untokened statement failing rejects ALL its submissions with one shared error; tokened ones in the same batch still succeed", async () => {
      const target: TestTarget = makeTarget({
        impl: async (
          _rows: Array<JSONObject>,
          options?: InsertRowsOptions,
        ): Promise<void> => {
          if (options?.dedupToken?.startsWith("fanin:")) {
            // Non-retryable: plain error with no recognized code/message.
            throw new Error("merged statement rejected");
          }
        },
      });
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({ maxBatchRows: 6, maxWaitMs: 60_000 }),
      );

      const tokened: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2),
        { dedupToken: "job-a:TestTable:0" },
      );
      const untokenedFirst: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2, 2),
      );
      const untokenedSecond: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2, 4),
      );

      // The tokened submission's ack resolves even though its batch-mate failed.
      await tokened.flushed;

      const errFirst: Error = await captureRejection(untokenedFirst.flushed);
      const errSecond: Error = await captureRejection(untokenedSecond.flushed);

      expect(errFirst).toBeInstanceOf(FanInInsertError);
      expect(errFirst.message).toContain("merged statement rejected");
      expect(errFirst.message).toContain("after 1 attempt(s)");
      /*
       * The SAME error instance reaches both untokened acks — that identity
       * is what proves they shared one merged statement rather than each
       * failing its own.
       */
      expect(errSecond).toBe(errFirst);

      // Two statements: the tokened one (ok) and the merged untokened one (failed).
      expect(target.insertJsonRows).toHaveBeenCalledTimes(2);
      expect(callOptions(target, 0).dedupToken).toBe("job-a:TestTable:0");
      expect(callOptions(target, 1).dedupToken).toMatch(/^fanin:TestTable:/);
      expect(rowSeqs(callRows(target, 1))).toEqual([2, 3, 4, 5]);

      // Failure still drains the writer's accounting.
      expect(writer.getStats()).toEqual({
        bufferedRows: 0,
        pendingRows: 0,
        activeInserts: 0,
      });
    });
  });
});

/*
 * 2026-11-27: while ClickHouse refused inserts, KEDA scaled the workers on
 * the backlog of telemetry it could not store, and every new worker added
 * inserts. A writer whose insert ClickHouse refuses twice in a row marks it
 * (TelemetryInsertBackpressure), and the autoscaler stops counting that
 * telemetry.
 */
describe("marking ClickHouse as pushing back", () => {
  test("an insert refused for overload twice in a row marks it", async () => {
    const record: jest.SpyInstance = jest
      .spyOn(TelemetryInsertBackpressure, "record")
      .mockImplementation(() => {
        return undefined;
      });
    const target: TestTarget = makeTarget({
      impl: failNTimesImpl(2, clickHouseError("252", "Too many parts")),
    });
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions({ maxBatchRows: 2, maxWaitMs: 60_000 }),
    );

    try {
      const result: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2),
      );
      await result.flushed;

      expect(target.insertJsonRows).toHaveBeenCalledTimes(3);
      expect(record).toHaveBeenCalledTimes(1);
    } finally {
      record.mockRestore();
    }
  });

  test("one blip a retry gets past marks nothing", async () => {
    const record: jest.SpyInstance = jest
      .spyOn(TelemetryInsertBackpressure, "record")
      .mockImplementation(() => {
        return undefined;
      });
    const target: TestTarget = makeTarget({
      impl: failNTimesImpl(1, clickHouseError("202")),
    });
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions({ maxBatchRows: 2, maxWaitMs: 60_000 }),
    );

    try {
      const result: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2),
      );
      await result.flushed;

      expect(record).not.toHaveBeenCalled();
    } finally {
      record.mockRestore();
    }
  });

  test("an insert ClickHouse refuses for its content is not pushing back", async () => {
    const record: jest.SpyInstance = jest
      .spyOn(TelemetryInsertBackpressure, "record")
      .mockImplementation(() => {
        return undefined;
      });
    const target: TestTarget = makeTarget({
      impl: failNTimesImpl(10, clickHouseError("60", "Unknown table")),
    });
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions({ maxBatchRows: 2, maxWaitMs: 60_000 }),
    );

    try {
      const result: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2),
      );
      await expect(result.flushed).rejects.toThrow();

      expect(record).not.toHaveBeenCalled();
    } finally {
      record.mockRestore();
    }
  });
});

/*
 * #12765: ClickHouse refuses every insert into a read-only table - its
 * Keeper session lost, its disk full - and the writer gives up at once, so
 * the backpressure flag above never saw it while no telemetry was saved.
 * The writer keeps the refusal, by table, for OneUptime Health to say
 * (TelemetryInsertRefusals), and clears it once the table takes its
 * inserts again.
 */
describe("keeping the inserts ClickHouse refused, for OneUptime Health", () => {
  test("an insert refused with TABLE_IS_READ_ONLY is kept, by its table, at once", async () => {
    const record: jest.SpyInstance = jest
      .spyOn(TelemetryInsertRefusals, "record")
      .mockImplementation(() => {
        return undefined;
      });
    const readOnly: ClickHouseError = clickHouseError(
      "242",
      "Table is in readonly mode: replica_path=/clickhouse/tables/0/oneuptime/LogItemV3Local",
    );
    const target: TestTarget = makeTarget({
      tableName: "LogItemV3",
      impl: failNTimesImpl(10, readOnly),
    });
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions({ maxBatchRows: 2, maxWaitMs: 60_000 }),
    );

    try {
      const result: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2),
      );
      await expect(result.flushed).rejects.toThrow();

      // Not retried: no retry gets past a read-only table.
      expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
      expect(record).toHaveBeenCalledTimes(1);
      expect(record).toHaveBeenCalledWith({
        tableName: "LogItemV3",
        error: readOnly,
      });
    } finally {
      record.mockRestore();
    }
  });

  test("every insert that gives up is handed over: only the refusals OneUptime Health says are kept", async () => {
    const record: jest.SpyInstance = jest
      .spyOn(TelemetryInsertRefusals, "record")
      .mockImplementation(() => {
        return undefined;
      });
    const target: TestTarget = makeTarget({
      impl: failNTimesImpl(10, clickHouseError("60", "Unknown table")),
    });
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions({ maxBatchRows: 2, maxWaitMs: 60_000 }),
    );

    try {
      const result: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2),
      );
      await expect(result.flushed).rejects.toThrow();

      expect(record).toHaveBeenCalledTimes(1);
    } finally {
      record.mockRestore();
    }
  });

  test("a refusal a retry gets past is the backpressure flag's, not one to keep", async () => {
    const record: jest.SpyInstance = jest
      .spyOn(TelemetryInsertRefusals, "record")
      .mockImplementation(() => {
        return undefined;
      });
    const target: TestTarget = makeTarget({
      impl: failNTimesImpl(2, clickHouseError("252", "Too many parts")),
    });
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions({ maxBatchRows: 2, maxWaitMs: 60_000 }),
    );

    try {
      const result: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2),
      );
      await result.flushed;

      expect(record).not.toHaveBeenCalled();
    } finally {
      record.mockRestore();
    }
  });

  test("an insert that goes through clears its table's refusal", async () => {
    const clear: jest.SpyInstance = jest
      .spyOn(TelemetryInsertRefusals, "clear")
      .mockImplementation(() => {
        return undefined;
      });
    const target: TestTarget = makeTarget({ tableName: "SpanItemV3" });
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions({ maxBatchRows: 2, maxWaitMs: 60_000 }),
    );

    try {
      const result: FanInSubmitResult = await writer.submit(
        target,
        makeRows(2),
      );
      await result.flushed;

      expect(clear).toHaveBeenCalledWith("SpanItemV3");
    } finally {
      clear.mockRestore();
    }
  });
});

describe("isRetryableInsertError", () => {
  test.each([["202"], ["209"], ["210"], ["241"], ["252"], ["319"]])(
    "ClickHouseError code %s is retryable",
    (code: string) => {
      expect(isRetryableInsertError(clickHouseError(code))).toBe(true);
    },
  );

  test.each([["60"], ["81"], ["1000"], ["404"]])(
    "ClickHouseError code %s is NOT retryable",
    (code: string) => {
      expect(isRetryableInsertError(clickHouseError(code))).toBe(false);
    },
  );

  test.each([
    ["ECONNRESET"],
    ["ECONNREFUSED"],
    ["ECONNABORTED"],
    ["ETIMEDOUT"],
    ["EPIPE"],
    ["EAI_AGAIN"],
  ])("socket code %s on a plain Error is retryable", (code: string) => {
    const err: Error = Object.assign(new Error(`syscall failed: ${code}`), {
      code,
    });
    expect(isRetryableInsertError(err)).toBe(true);
  });

  test("unknown socket code (ENOENT) is not retryable", () => {
    const err: Error = Object.assign(new Error("no such file"), {
      code: "ENOENT",
    });
    expect(isRetryableInsertError(err)).toBe(false);
  });

  test("duck-typed numeric-string code on a plain Error follows the ClickHouse code list", () => {
    const retryable: Error = Object.assign(new Error("duplicated package"), {
      code: "202",
    });
    const notRetryable: Error = Object.assign(new Error("duplicated package"), {
      code: "57",
    });
    expect(isRetryableInsertError(retryable)).toBe(true);
    expect(isRetryableInsertError(notRetryable)).toBe(false);
  });

  test("a NUMERIC (non-string) code does not match and falls through to the message checks", () => {
    const err: Error = Object.assign(new Error("some failure"), { code: 202 });
    expect(isRetryableInsertError(err)).toBe(false);
  });

  test("plain Error('Timeout error.') is retryable", () => {
    expect(isRetryableInsertError(new Error("Timeout error."))).toBe(true);
  });

  test("message containing 'socket hang up' is retryable", () => {
    expect(isRetryableInsertError(new Error("socket hang up"))).toBe(true);
  });

  test("ordinary errors and non-errors are not retryable", () => {
    expect(isRetryableInsertError(new Error("something else"))).toBe(false);
    expect(isRetryableInsertError(null)).toBe(false);
    expect(isRetryableInsertError(undefined)).toBe(false);
    expect(isRetryableInsertError("Timeout error.")).toBe(false);
    expect(isRetryableInsertError(42)).toBe(false);
    expect(isRetryableInsertError({ code: "202" })).toBe(false);
  });
});

describe("FanInInsertError", () => {
  test("formats table, attempts, and an Error cause (with chained stack)", () => {
    const cause: Error = new Error("underlying failure");
    const err: FanInInsertError = new FanInInsertError({
      tableName: "MetricSum",
      attempts: 4,
      cause,
    });

    expect(err.name).toBe("FanInInsertError");
    expect(err.message).toBe(
      "Fan-in insert into MetricSum failed after 4 attempt(s): underlying failure",
    );
    expect(err.stack).toContain("Caused by:");
  });

  test("stringifies a non-Error cause", () => {
    const err: FanInInsertError = new FanInInsertError({
      tableName: "LogItems",
      attempts: 1,
      cause: "boom",
    });
    expect(err.message).toBe(
      "Fan-in insert into LogItems failed after 1 attempt(s): boom",
    );
  });
});

describe("readFanInWriterOptionsFromEnv", () => {
  const ENV_KEYS: Array<string> = [
    "TELEMETRY_FANIN_MAX_BATCH_ROWS",
    "TELEMETRY_FANIN_MAX_WAIT_MS",
    "TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS",
    "TELEMETRY_FANIN_MAX_PENDING_ROWS",
    "TELEMETRY_FANIN_RETRY_MAX_ATTEMPTS",
    "TELEMETRY_FANIN_RETRY_BASE_DELAY_MS",
    "TELEMETRY_FANIN_RETRY_MAX_DELAY_MS",
    "TELEMETRY_ASYNC_INSERT_MAX_DATA_SIZE_BYTES",
    "TELEMETRY_ASYNC_INSERT_BUSY_TIMEOUT_MS",
  ];

  function withEnv(
    env: Record<string, string | undefined>,
    run: () => void,
  ): void {
    const saved: Record<string, string | undefined> = {};
    for (const key of ENV_KEYS) {
      saved[key] = process.env[key];
    }
    try {
      for (const key of ENV_KEYS) {
        const value: string | undefined = env[key];
        if (value === undefined) {
          delete process.env[key];
        } else {
          process.env[key] = value;
        }
      }
      run();
    } finally {
      for (const key of ENV_KEYS) {
        const value: string | undefined = saved[key];
        if (value === undefined) {
          delete process.env[key];
        } else {
          process.env[key] = value;
        }
      }
    }
  }

  test("returns documented defaults when nothing is set", () => {
    withEnv({}, () => {
      const options: FanInWriterOptions = readFanInWriterOptionsFromEnv();
      expect(options.maxBatchRows).toBe(100_000);
      expect(options.maxWaitMs).toBe(5000);
      expect(options.maxConcurrentInserts).toBe(4);
      expect(options.maxPendingRows).toBe(200_000);
      expect(options.retryMaxAttempts).toBe(6);
      expect(options.retryBaseDelayMs).toBe(250);
      expect(options.retryMaxDelayMs).toBe(10_000);
    });
  });

  test("reads positive integer overrides from the environment", () => {
    withEnv(
      {
        TELEMETRY_FANIN_MAX_BATCH_ROWS: "123",
        TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS: "2",
      },
      () => {
        const options: FanInWriterOptions = readFanInWriterOptionsFromEnv();
        expect(options.maxBatchRows).toBe(123);
        expect(options.maxConcurrentInserts).toBe(2);
        expect(options.maxWaitMs).toBe(5000); // untouched default
      },
    );
  });

  test("non-numeric, zero, and negative values fall back to defaults", () => {
    withEnv(
      {
        TELEMETRY_FANIN_MAX_BATCH_ROWS: "not-a-number",
        TELEMETRY_FANIN_MAX_WAIT_MS: "0",
        TELEMETRY_FANIN_MAX_PENDING_ROWS: "-5",
      },
      () => {
        const options: FanInWriterOptions = readFanInWriterOptionsFromEnv();
        expect(options.maxBatchRows).toBe(100_000);
        expect(options.maxWaitMs).toBe(5000);
        expect(options.maxPendingRows).toBe(200_000);
      },
    );
  });

  test("every insert keeps ClickHouse's async-insert buffer: 100 MiB of data and a one-second wait, ClickHouse Cloud's defaults", () => {
    withEnv({}, () => {
      expect(DEFAULT_ASYNC_INSERT_MAX_DATA_SIZE_BYTES).toBe(104_857_600);
      expect(DEFAULT_ASYNC_INSERT_BUSY_TIMEOUT_MS).toBe(1000);

      const options: FanInWriterOptions = readFanInWriterOptionsFromEnv();
      expect(options.insertClickhouseSettings).toEqual({
        // UInt64, which @clickhouse/client types as a string.
        async_insert_max_data_size: "104857600",
        // The name every ClickHouse release knows (an alias from 24.2).
        async_insert_busy_timeout_ms: 1000,
        // A flush of rows over up to 1,000 days is stored (#12509).
        max_partitions_per_insert_block: "1000",
      });
      expect(readAsyncInsertBufferSettingsFromEnv()).toEqual(
        options.insertClickhouseSettings,
      );
    });
  });

  /*
   * An async insert's settings are its flush's, and a shard's slice of it
   * is sent with them (#12509): back-filled rows over up to 1,000 days are
   * stored in the flush they share with other clients' rows, as an insert
   * made again after a refusal stores them (#12221).
   */
  test("every insert allows its flush the partitions an insert made again after a refusal may write: 1,000 days", () => {
    withEnv({}, () => {
      expect(TOO_MANY_PARTITIONS_RETRY_MAX_PARTITIONS).toBe(1000);
      expect(
        readAsyncInsertBufferSettingsFromEnv()[
          "max_partitions_per_insert_block"
        ],
      ).toBe(String(TOO_MANY_PARTITIONS_RETRY_MAX_PARTITIONS));
    });

    // Whatever else the environment changes: every insert carries the same.
    withEnv(
      {
        TELEMETRY_ASYNC_INSERT_MAX_DATA_SIZE_BYTES: "268435456",
        TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT: "false",
      },
      () => {
        expect(
          readAsyncInsertBufferSettingsFromEnv()[
            "max_partitions_per_insert_block"
          ],
        ).toBe("1000");
      },
    );
  });

  test("the buffer limits can be changed from the environment, and fall back to the defaults on a bad value", () => {
    withEnv(
      {
        TELEMETRY_ASYNC_INSERT_MAX_DATA_SIZE_BYTES: "268435456",
        TELEMETRY_ASYNC_INSERT_BUSY_TIMEOUT_MS: "2000",
      },
      () => {
        expect(readAsyncInsertBufferSettingsFromEnv()).toEqual({
          async_insert_max_data_size: "268435456",
          async_insert_busy_timeout_ms: 2000,
          max_partitions_per_insert_block: "1000",
        });
      },
    );

    withEnv(
      {
        TELEMETRY_ASYNC_INSERT_MAX_DATA_SIZE_BYTES: "lots",
        TELEMETRY_ASYNC_INSERT_BUSY_TIMEOUT_MS: "0",
      },
      () => {
        expect(readAsyncInsertBufferSettingsFromEnv()).toEqual({
          async_insert_max_data_size: "104857600",
          async_insert_busy_timeout_ms: 1000,
          max_partitions_per_insert_block: "1000",
        });
      },
    );
  });
});

/*
 * The blocks below cover the adversarial-review rework: flushAll's re-cut
 * loop with the acceptingSubmits guard (rows that buffer only after the
 * drain begins must still be drained), how every job's submissions merge
 * and what a retried job stores, and pushObservedAck's pre-observed
 * durability acks.
 */

describe("flushAll strand regressions", () => {
  test("capacity-parked submit: flushAll also drains rows that buffer only after its first pass releases capacity", async () => {
    const gate: Deferred = deferred();
    let firstInsertCall: boolean = true;
    const target: TestTarget = makeTarget({
      impl: async (): Promise<void> => {
        if (firstInsertCall) {
          firstInsertCall = false;
          await gate.promise;
        }
      },
    });
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions({
        maxPendingRows: 5,
        maxBatchRows: 100,
        maxWaitMs: 60_000,
      }),
    );

    // A fills the high-water mark exactly and stays buffered (below maxBatchRows).
    const first: FanInSubmitResult = await writer.submit(target, makeRows(5));
    expect(target.insertJsonRows).not.toHaveBeenCalled();
    expect(writer.getStats().bufferedRows).toBe(5);

    // B parks in waitForCapacity — its rows are not buffered anywhere yet.
    let accepted: boolean = false;
    const secondAcceptance: Promise<FanInSubmitResult> = writer
      .submit(target, makeRows(3, 100))
      .then((result: FanInSubmitResult) => {
        accepted = true;
        return result;
      });

    let insertCallsWhenFlushAllResolved: number = -1;
    const flushPromise: Promise<void> = writer.flushAll().then((): void => {
      insertCallsWhenFlushAllResolved = target.insertJsonRows.mock.calls.length;
    });

    // flushAll dispatched A into the gated insert; B is still parked.
    await tick(25);
    expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
    expect(rowSeqs(callRows(target, 0))).toEqual([0, 1, 2, 3, 4]);
    expect(accepted).toBe(false);
    expect(await stillPendingAfter(flushPromise, 5)).toBe(true);

    /*
     * A lands → its dispatch releases capacity → B wakes and buffers its
     * rows WITHOUT creating a dispatch (3 < maxBatchRows; its flush timer
     * is 60s and unref'd). flushAll must re-cut and drain B too — this
     * previously stranded B's rows.
     */
    gate.resolve();
    await flushPromise;

    expect(insertCallsWhenFlushAllResolved).toBe(2);
    expect(target.insertJsonRows).toHaveBeenCalledTimes(2);
    expect(rowSeqs(callRows(target, 1))).toEqual([100, 101, 102]);
    expect(writer.getStats().bufferedRows).toBe(0);

    // BOTH durability acks resolved — B's rows were not stranded.
    const second: FanInSubmitResult = await secondAcceptance;
    expect(accepted).toBe(true);
    await first.flushed;
    await second.flushed;
    expect(writer.getStats()).toEqual({
      bufferedRows: 0,
      pendingRows: 0,
      activeInserts: 0,
    });
  });

  test("un-awaited submit: flushAll waits out a submit still parked on its acceptance microtask", async () => {
    const target: TestTarget = makeTarget();
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions({ maxBatchRows: 100, maxWaitMs: 60_000 }),
    );

    /*
     * No await between submit() and flushAll(): the submit has not yet
     * buffered its rows (it is parked on waitForCapacity's fast-path
     * microtask). flushAll previously concluded the drain before those
     * rows landed in the buffer, returning with them stranded.
     */
    const submitPromise: Promise<FanInSubmitResult> = writer.submit(
      target,
      makeRows(3),
    );
    await writer.flushAll();

    expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
    expect(rowSeqs(callRows(target, 0))).toEqual([0, 1, 2]);
    expect(writer.getStats().bufferedRows).toBe(0);

    const result: FanInSubmitResult = await submitPromise;
    await result.flushed;
    expect(writer.getStats()).toEqual({
      bufferedRows: 0,
      pendingRows: 0,
      activeInserts: 0,
    });
  });
});

describe("every telemetry job's submissions merge (#11545)", () => {
  /*
   * A telemetry job hands its rows to the writer with no token of its own,
   * whatever its kind. The low-volume signals - profiles, syslog, fluent
   * logs, security events, Kubernetes cost - once ran in a per-job scope
   * that gave each of their submissions an INSERT of its own, under a token
   * ClickHouse no longer saw (#11536); now theirs merge like everyone's.
   */
  test("several jobs' submissions to one table go out as one insert under one minted token", async () => {
    const target: TestTarget = makeTarget();
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions({ maxBatchRows: 100, maxWaitMs: 60_000 }),
    );

    const acks: Array<Promise<void>> = [];
    for (let job: number = 0; job < 4; job++) {
      acks.push((await writer.submit(target, makeRows(3, job * 10))).flushed);
    }

    expect(target.insertJsonRows).not.toHaveBeenCalled();
    await writer.flushAll();
    await Promise.all(acks);

    expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
    expect(rowSeqs(callRows(target, 0))).toEqual([
      0, 1, 2, 10, 11, 12, 20, 21, 22, 30, 31, 32,
    ]);
    expect(callOptions(target, 0).dedupToken).toMatch(/^fanin:TestTable:/);
  });

  test("a simulated BullMQ retry of the jobs a refused insert failed stores each job's rows once", async () => {
    // What ClickHouse stored: the first insert is refused, so none of its rows.
    const stored: Array<JSONObject> = [];
    let refuses: boolean = true;
    const target: TestTarget = makeTarget({
      impl: async (rows: Array<JSONObject>): Promise<void> => {
        if (refuses) {
          refuses = false;
          throw clickHouseError("60", "Unknown table");
        }
        stored.push(...rows);
      },
    });

    // Three jobs, as a worker runs them: their submissions in one batch.
    const runJobs: () => Promise<Array<string>> = async (): Promise<
      Array<string>
    > => {
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
        makeOptions({ maxBatchRows: 100, maxWaitMs: 60_000 }),
      );
      const acks: Array<Promise<void>> = [];

      for (let job: number = 0; job < 3; job++) {
        acks.push((await writer.submit(target, makeRows(2, job * 10))).flushed);
      }

      await writer.flushAll();

      return (await Promise.allSettled(acks)).map(
        (outcome: PromiseSettledResult<void>): string => {
          return outcome.status;
        },
      );
    };

    // The refused insert fails every job in its batch, and stored nothing.
    expect(await runJobs()).toEqual(["rejected", "rejected", "rejected"]);
    expect(stored).toEqual([]);

    // BullMQ runs each again: every job's rows land, once.
    expect(await runJobs()).toEqual(["fulfilled", "fulfilled", "fulfilled"]);
    expect(rowSeqs(stored)).toEqual([0, 1, 10, 11, 20, 21]);
    expect(target.insertJsonRows).toHaveBeenCalledTimes(2);
  });

  test("a retried insert of a merged batch re-sends the same rows under the same minted token, never a new batch", async () => {
    const target: TestTarget = makeTarget({
      impl: failNTimesImpl(
        1,
        clickHouseError("202", "Too many simultaneous queries. Maximum: 1000"),
      ),
    });
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions({
        maxBatchRows: 100,
        maxWaitMs: 60_000,
        retryMaxAttempts: 3,
      }),
    );

    const acks: Array<Promise<void>> = [];
    acks.push((await writer.submit(target, makeRows(2))).flushed);
    acks.push((await writer.submit(target, makeRows(2, 10))).flushed);
    await writer.flushAll();
    await Promise.all(acks);

    expect(target.insertJsonRows).toHaveBeenCalledTimes(2);
    expect(callOptions(target, 1).dedupToken).toBe(
      callOptions(target, 0).dedupToken,
    );
    expect(rowSeqs(callRows(target, 1))).toEqual(rowSeqs(callRows(target, 0)));
    expect(rowSeqs(callRows(target, 1))).toEqual([0, 1, 10, 11]);
  });
});

describe("pushObservedAck", () => {
  class WrappedStorageError extends Error {
    public constructor(message: string) {
      super(message);
      this.name = "WrappedStorageError";
    }
  }

  test("a rejected flushed promise fires no unhandledRejection and delivers the wrapped error at the await point", async () => {
    const unhandledReasons: Array<unknown> = [];
    const onUnhandledRejection: (reason: unknown) => void = (
      reason: unknown,
    ): void => {
      unhandledReasons.push(reason);
    };
    process.on("unhandledRejection", onUnhandledRejection);

    try {
      const pendingAcks: Array<Promise<void>> = [];
      const flushed: Promise<void> = Promise.reject(
        new Error("insert definitively failed"),
      );

      pushObservedAck(pendingAcks, flushed, (err: Error): Error => {
        return new WrappedStorageError(
          `Telemetry write failed: ${err.message}`,
        );
      });
      expect(pendingAcks).toHaveLength(1);

      // An unobserved rejection would surface within a few macrotasks.
      await tick(30);
      expect(unhandledReasons).toEqual([]);

      // …but it is still delivered for real at the job's await point.
      const settled: Array<PromiseSettledResult<void>> =
        await Promise.allSettled(pendingAcks);
      const firstSettled: PromiseSettledResult<void> = settled[0]!;
      expect(firstSettled.status).toBe("rejected");
      if (firstSettled.status !== "rejected") {
        throw new Error("Expected the ack to be rejected.");
      }
      expect(firstSettled.reason).toBeInstanceOf(WrappedStorageError);
      expect((firstSettled.reason as Error).message).toBe(
        "Telemetry write failed: insert definitively failed",
      );
    } finally {
      process.removeListener("unhandledRejection", onUnhandledRejection);
    }
  });

  test("a resolved flushed promise pushes a resolving ack", async () => {
    const pendingAcks: Array<Promise<void>> = [];
    pushObservedAck(pendingAcks, Promise.resolve(), (err: Error): Error => {
      return new WrappedStorageError(err.message);
    });

    expect(pendingAcks).toHaveLength(1);
    await expect(Promise.all(pendingAcks)).resolves.toEqual([undefined]);
  });
});

describe("explicit dedup tokens (writer-tier passthrough)", () => {
  test("submit honors options.dedupToken", async () => {
    const target: TestTarget = makeTarget();
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions(),
    );

    const submission: FanInSubmitResult = await writer.submit(
      target,
      makeRows(3),
      { dedupToken: "job-9:TestTable:2" },
    );
    await writer.flushAll();
    await submission.flushed;

    expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
    expect(callOptions(target, 0).dedupToken).toBe("job-9:TestTable:2");
  });

  test("failure isolation: a non-retryable failure on one token group rejects only that group's ack", async () => {
    const target: TestTarget = makeTarget({
      impl: async (
        rows: Array<JSONObject>,
        options?: InsertRowsOptions,
      ): Promise<void> => {
        if (options?.dedupToken === "group-0") {
          throw clickHouseError("60", `Unknown table (${rows.length} rows)`);
        }
      },
    });
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions({ maxBatchRows: 100, maxWaitMs: 60_000 }),
    );

    const acks: Array<Promise<void>> = [];
    acks.push(
      (await writer.submit(target, makeRows(2), { dedupToken: "group-0" }))
        .flushed,
    );
    acks.push(
      (await writer.submit(target, makeRows(2, 2), { dedupToken: "group-1" }))
        .flushed,
    );

    // Handler attached BEFORE the flush so the rejection is always observed.
    const firstOutcome: Promise<Error> = captureRejection(acks[0]!);
    await writer.flushAll();

    const err: Error = await firstOutcome;
    expect(err).toBeInstanceOf(FanInInsertError);
    expect(err.message).toContain("after 1 attempt(s)");
    expect(err.message).toContain("Unknown table");

    // The sibling token group in the SAME batch still lands and resolves.
    await acks[1]!;
    expect(target.insertJsonRows).toHaveBeenCalledTimes(2);
    expect(callOptions(target, 0).dedupToken).toBe("group-0");
    expect(callOptions(target, 1).dedupToken).toBe("group-1");
    expect(writer.getStats()).toEqual({
      bufferedRows: 0,
      pendingRows: 0,
      activeInserts: 0,
    });
  });

  test("tokened retry: transient 202 failures retry with the SAME token, never a fanin token", async () => {
    const target: TestTarget = makeTarget({
      impl: failNTimesImpl(
        2,
        clickHouseError("202", "Too many simultaneous queries. Maximum: 1000"),
      ),
    });
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions({
        maxBatchRows: 2,
        maxWaitMs: 60_000,
        retryMaxAttempts: 5,
      }),
    );

    const submission: FanInSubmitResult = await writer.submit(
      target,
      makeRows(2),
      { dedupToken: "worker-group:TestTable" },
    );
    await submission.flushed;

    expect(target.insertJsonRows).toHaveBeenCalledTimes(3);
    const tokens: Array<string | undefined> = [0, 1, 2].map(
      (callIndex: number) => {
        return callOptions(target, callIndex).dedupToken;
      },
    );
    expect(tokens).toEqual([
      "worker-group:TestTable",
      "worker-group:TestTable",
      "worker-group:TestTable",
    ]);
    // Every attempt re-sends the identical row set.
    expect(rowSeqs(callRows(target, 2))).toEqual([0, 1]);
  });

  test("distinct explicit tokens in one batch insert individually", async () => {
    const target: TestTarget = makeTarget();
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions({ maxBatchRows: 100 }),
    );

    await writer.submit(target, makeRows(2, 0), { dedupToken: "token-a" });
    await writer.submit(target, makeRows(2, 2), { dedupToken: "token-b" });
    await writer.flushAll();

    expect(target.insertJsonRows).toHaveBeenCalledTimes(2);
    expect(callOptions(target, 0).dedupToken).toBe("token-a");
    expect(callOptions(target, 1).dedupToken).toBe("token-b");
    expect(rowSeqs(callRows(target, 0))).toEqual([0, 1]);
    expect(rowSeqs(callRows(target, 1))).toEqual([2, 3]);
  });
});

describe("insert transport hook", () => {
  test("a transport is told each submission's rows in the group, so a split keeps every job's rows in one post", async () => {
    const target: TestTarget = makeTarget();
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions({ maxBatchRows: 100, maxWaitMs: 60_000 }),
    );
    const handedOn: Array<Array<number> | undefined> = [];
    writer.setInsertTransport(
      async (
        _transportTarget: FanInInsertTarget,
        _rows: Array<JSONObject>,
        options: {
          dedupToken: string;
          clickhouseSettings: ClickHouseSettings | undefined;
          submissionRowCounts?: Array<number> | undefined;
        },
      ): Promise<void> => {
        handedOn.push(options.submissionRowCounts);
      },
    );

    // Three jobs' submissions, merged into one group.
    const acks: Array<Promise<void>> = [];
    acks.push((await writer.submit(target, makeRows(3))).flushed);
    acks.push((await writer.submit(target, makeRows(1, 3))).flushed);
    acks.push((await writer.submit(target, makeRows(2, 4))).flushed);
    await writer.flushAll();
    await Promise.all(acks);

    expect(handedOn).toEqual([[3, 1, 2]]);
  });

  test("an installed transport replaces the direct insert and receives token + settings", async () => {
    const target: TestTarget = makeTarget();
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions(),
    );
    const transportCalls: Array<{
      tableName: string;
      rows: Array<JSONObject>;
      dedupToken: string;
      clickhouseSettings: ClickHouseSettings | undefined;
    }> = [];
    writer.setInsertTransport(
      async (
        transportTarget: FanInInsertTarget,
        rows: Array<JSONObject>,
        options: {
          dedupToken: string;
          clickhouseSettings: ClickHouseSettings | undefined;
        },
      ): Promise<void> => {
        transportCalls.push({
          tableName: transportTarget.model.tableName,
          rows,
          dedupToken: options.dedupToken,
          clickhouseSettings: options.clickhouseSettings,
        });
      },
    );

    const submission: FanInSubmitResult = await writer.submit(
      target,
      makeRows(2),
      {
        dedupToken: "remote-token",
        clickhouseSettings: { async_insert: 1 },
      },
    );
    await writer.flushAll();
    await submission.flushed;

    expect(target.insertJsonRows).not.toHaveBeenCalled();
    expect(transportCalls).toHaveLength(1);
    expect(transportCalls[0]!.tableName).toBe("TestTable");
    expect(transportCalls[0]!.dedupToken).toBe("remote-token");
    expect(transportCalls[0]!.clickhouseSettings).toEqual({ async_insert: 1 });
    expect(rowSeqs(transportCalls[0]!.rows)).toEqual([0, 1]);
  });

  test("a transport is handed the submission's own settings: the writer tier adds its insertClickhouseSettings where it inserts", async () => {
    const target: TestTarget = makeTarget();
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions({
        insertClickhouseSettings: { async_insert_busy_timeout_ms: 1000 },
      }),
    );
    const handedOn: Array<ClickHouseSettings | undefined> = [];
    writer.setInsertTransport(
      async (
        _transportTarget: FanInInsertTarget,
        _rows: Array<JSONObject>,
        options: {
          dedupToken: string;
          clickhouseSettings: ClickHouseSettings | undefined;
        },
      ): Promise<void> => {
        handedOn.push(options.clickhouseSettings);
      },
    );

    const submission: FanInSubmitResult = await writer.submit(
      target,
      makeRows(2),
      { clickhouseSettings: { distributed_foreground_insert: 1 } },
    );
    await writer.flushAll();
    await submission.flushed;

    expect(target.insertJsonRows).not.toHaveBeenCalled();
    expect(handedOn).toEqual([{ distributed_foreground_insert: 1 }]);
  });

  test("TransientInsertError from the transport retries with the SAME token", async () => {
    const target: TestTarget = makeTarget();
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions(),
    );
    const seenTokens: Array<string> = [];
    let attempts: number = 0;
    writer.setInsertTransport(
      async (
        _transportTarget: FanInInsertTarget,
        _rows: Array<JSONObject>,
        options: {
          dedupToken: string;
          clickhouseSettings: ClickHouseSettings | undefined;
        },
      ): Promise<void> => {
        seenTokens.push(options.dedupToken);
        attempts++;
        if (attempts < 3) {
          throw new TransientInsertError("writer tier is shedding load (429)");
        }
      },
    );

    const submission: FanInSubmitResult = await writer.submit(
      target,
      makeRows(1),
      { dedupToken: "sticky-token" },
    );
    await writer.flushAll();
    await expect(submission.flushed).resolves.toBeUndefined();

    expect(seenTokens).toEqual([
      "sticky-token",
      "sticky-token",
      "sticky-token",
    ]);
  });

  test("a permanent transport error fails the ack after one attempt", async () => {
    const target: TestTarget = makeTarget();
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions(),
    );
    let attempts: number = 0;
    writer.setInsertTransport(async (): Promise<void> => {
      attempts++;
      throw new Error("writer returned 400: unknown table");
    });

    const submission: FanInSubmitResult = await writer.submit(
      target,
      makeRows(1),
      { dedupToken: "token" },
    );
    await writer.flushAll();

    const err: Error = await captureRejection(submission.flushed);
    expect(err).toBeInstanceOf(FanInInsertError);
    expect(attempts).toBe(1);
  });

  test("clearing the transport restores the direct insert path", async () => {
    const target: TestTarget = makeTarget();
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions(),
    );
    writer.setInsertTransport(async (): Promise<void> => {
      throw new Error("should not be used");
    });
    writer.setInsertTransport(null);
    expect(writer.hasInsertTransport()).toBe(false);

    const submission: FanInSubmitResult = await writer.submit(
      target,
      makeRows(1),
      { dedupToken: "token" },
    );
    await writer.flushAll();
    await submission.flushed;

    expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
  });
});

describe("isRetryableInsertError — TransientInsertError", () => {
  test("TransientInsertError is retryable", () => {
    expect(isRetryableInsertError(new TransientInsertError("shed"))).toBe(true);
  });

  test("duck-typed TransientInsertError (duplicate module instance) is retryable", () => {
    const err: Error = new Error("shed");
    err.name = "TransientInsertError";
    expect(isRetryableInsertError(err)).toBe(true);
  });

  test("FanInInsertError keeps its structured cause", () => {
    const cause: TransientInsertError = new TransientInsertError("503");
    const err: FanInInsertError = new FanInInsertError({
      tableName: "T",
      attempts: 3,
      cause,
    });
    expect(err.causeError).toBe(cause);
    expect(isRetryableInsertError(err.causeError)).toBe(true);
  });
});

/*
 * The batcher counts ROWS, not bytes, so one global maxBatchRows cannot be
 * right for tables whose rows differ by orders of magnitude. A session replay
 * chunk row carries the whole decompressed rrweb payload in one column, so at
 * the global 100,000 default a single flush would attempt a multi-hundred-MB
 * insert.
 */
describe("per-table maxBatchRows override", () => {
  test("a table with an override flushes at the override, not the global", async () => {
    const target: TestTarget = makeTarget({ tableName: "RumSessionChunkV1" });

    // maxWaitMs is huge on purpose: a timer-triggered flush would prove nothing.
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions({
        maxBatchRows: 100,
        maxWaitMs: 60_000,
        maxBatchRowsByTable: { RumSessionChunkV1: 3 },
      }),
    );

    const result: FanInSubmitResult = await writer.submit(target, makeRows(3));

    await result.flushed;

    expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
    expect(rowSeqs(callRows(target, 0))).toEqual([0, 1, 2]);
  });

  test("a table without an override keeps the global maxBatchRows", async () => {
    const target: TestTarget = makeTarget({ tableName: "SpanItem" });

    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions({
        maxBatchRows: 100,
        maxWaitMs: 25,
        maxBatchRowsByTable: { RumSessionChunkV1: 3 },
      }),
    );

    const result: FanInSubmitResult = await writer.submit(target, makeRows(3));

    // Not size-triggered at 3 rows; only the timer gets this one out.
    expect(target.insertJsonRows).not.toHaveBeenCalled();

    await result.flushed;

    expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
  });

  test("a non-positive override is ignored rather than honoured", async () => {
    const target: TestTarget = makeTarget({ tableName: "RumSessionChunkV1" });

    /*
     * A zero would make the cut loop spin, so the override is only applied
     * when it is a positive number.
     */
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions({
        maxBatchRows: 3,
        maxWaitMs: 60_000,
        maxBatchRowsByTable: { RumSessionChunkV1: 0 },
      }),
    );

    const result: FanInSubmitResult = await writer.submit(target, makeRows(3));

    await result.flushed;

    expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
  });

  test("the session replay override defaults to 2000 from the environment", () => {
    const saved: string | undefined =
      process.env["TELEMETRY_FANIN_MAX_BATCH_ROWS_SESSION_REPLAY"];

    delete process.env["TELEMETRY_FANIN_MAX_BATCH_ROWS_SESSION_REPLAY"];

    try {
      const options: FanInWriterOptions = readFanInWriterOptionsFromEnv();

      expect(options.maxBatchRowsByTable?.["RumSessionChunkV1"]).toBe(2000);
    } finally {
      if (saved === undefined) {
        delete process.env["TELEMETRY_FANIN_MAX_BATCH_ROWS_SESSION_REPLAY"];
      } else {
        process.env["TELEMETRY_FANIN_MAX_BATCH_ROWS_SESSION_REPLAY"] = saved;
      }
    }
  });

  test("the session replay override is readable from the environment", () => {
    const saved: string | undefined =
      process.env["TELEMETRY_FANIN_MAX_BATCH_ROWS_SESSION_REPLAY"];

    process.env["TELEMETRY_FANIN_MAX_BATCH_ROWS_SESSION_REPLAY"] = "500";

    try {
      const options: FanInWriterOptions = readFanInWriterOptionsFromEnv();

      expect(options.maxBatchRowsByTable?.["RumSessionChunkV1"]).toBe(500);
    } finally {
      if (saved === undefined) {
        delete process.env["TELEMETRY_FANIN_MAX_BATCH_ROWS_SESSION_REPLAY"];
      } else {
        process.env["TELEMETRY_FANIN_MAX_BATCH_ROWS_SESSION_REPLAY"] = saved;
      }
    }
  });
});

describe("coalesced tokened submissions and writer durability settings (#11739)", () => {
  test("coalesce: true merges distinct tokened submissions with compatible ClickHouse settings into one INSERT", async () => {
    const target: TestTarget = makeTarget();
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions({ maxBatchRows: 6, maxWaitMs: 60_000 }),
    );

    const a: FanInSubmitResult = await writer.submit(target, makeRows(2, 0), {
      dedupToken: "worker-a:TestTable:0",
      clickhouseSettings: { distributed_foreground_insert: 1 },
      coalesce: true,
    });
    const b: FanInSubmitResult = await writer.submit(target, makeRows(2, 10), {
      dedupToken: "worker-b:TestTable:0",
      clickhouseSettings: { distributed_foreground_insert: 1 },
      coalesce: true,
    });
    const c: FanInSubmitResult = await writer.submit(target, makeRows(2, 20), {
      dedupToken: "worker-c:TestTable:0",
      clickhouseSettings: { distributed_foreground_insert: 1 },
      coalesce: true,
    });

    await Promise.all([a.flushed, b.flushed, c.flushed]);

    expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
    expect(rowSeqs(callRows(target, 0))).toEqual([0, 1, 10, 11, 20, 21]);
    expect(callOptions(target, 0).dedupToken).toMatch(/^fanin:TestTable:/);
    expect(callOptions(target, 0).clickhouseSettings).toEqual({
      async_insert: 1,
      distributed_foreground_insert: 1,
    });
  });

  test("coalesce: true keeps incompatible ClickHouse settings in separate inserts", async () => {
    const target: TestTarget = makeTarget();
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter(
      makeOptions({ maxBatchRows: 6, maxWaitMs: 60_000 }),
    );

    const a: FanInSubmitResult = await writer.submit(target, makeRows(2, 0), {
      dedupToken: "worker-a:0",
      clickhouseSettings: { distributed_foreground_insert: 1 },
      coalesce: true,
    });
    const b: FanInSubmitResult = await writer.submit(target, makeRows(2, 10), {
      dedupToken: "worker-b:0",
      clickhouseSettings: { max_execution_time: 15 },
      coalesce: true,
    });
    const c: FanInSubmitResult = await writer.submit(target, makeRows(2, 20), {
      dedupToken: "worker-c:0",
      clickhouseSettings: { distributed_foreground_insert: 1 },
      coalesce: true,
    });

    await Promise.all([a.flushed, b.flushed, c.flushed]);

    expect(target.insertJsonRows).toHaveBeenCalledTimes(2);
    expect(rowSeqs(callRows(target, 0))).toEqual([0, 1, 20, 21]);
    expect(callOptions(target, 0).clickhouseSettings).toEqual({
      async_insert: 1,
      distributed_foreground_insert: 1,
    });
    expect(rowSeqs(callRows(target, 1))).toEqual([10, 11]);
    expect(callOptions(target, 1).dedupToken).toBe("worker-b:0");
    expect(callOptions(target, 1).clickhouseSettings).toEqual({
      async_insert: 1,
      max_execution_time: 15,
    });
  });

  test("readAsyncInsertBufferSettingsFromEnv honors TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT when set", () => {
    const saved: string | undefined =
      process.env["TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT"];
    try {
      delete process.env["TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT"];
      expect(readAsyncInsertBufferSettingsFromEnv()).toEqual({
        async_insert_max_data_size: "104857600",
        async_insert_busy_timeout_ms: 1000,
        max_partitions_per_insert_block: "1000",
      });

      process.env["TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT"] = "true";
      expect(readAsyncInsertBufferSettingsFromEnv()).toEqual({
        async_insert_max_data_size: "104857600",
        async_insert_busy_timeout_ms: 1000,
        max_partitions_per_insert_block: "1000",
        wait_for_async_insert: 1,
      });

      process.env["TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT"] = "0";
      expect(readAsyncInsertBufferSettingsFromEnv()).toEqual({
        async_insert_max_data_size: "104857600",
        async_insert_busy_timeout_ms: 1000,
        max_partitions_per_insert_block: "1000",
        wait_for_async_insert: 0,
      });
    } finally {
      if (saved === undefined) {
        delete process.env["TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT"];
      } else {
        process.env["TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT"] = saved;
      }
    }
  });
});
