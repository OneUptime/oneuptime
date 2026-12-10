import {
  DEFAULT_FANIN_HOLD_MAX_MS,
  DEFAULT_FANIN_HOLD_RETRY_MAX_DELAY_MS,
  FanInHoldInterruptedError,
  FanInInsertError,
  FanInInsertTarget,
  FanInSubmitResult,
  FanInWriterOptions,
  TelemetryFanInWriter,
  TransientInsertError,
  findInErrorChain,
  isFanInHoldInterrupted,
  isStorageRefusal,
  pushObservedAck,
  readFanInWriterOptionsFromEnv,
} from "../../../../Server/Utils/Telemetry/TelemetryFanInWriter";
import {
  mayRowsBeHeld,
  runWhereRowsMayBeHeld,
} from "../../../../Server/Utils/Telemetry/FanInHoldContext";
import TelemetryInsertBackpressure from "../../../../Server/Utils/Telemetry/TelemetryInsertBackpressure";
import logger from "../../../../Server/Utils/Logger";
import { JSONObject } from "../../../../Types/JSON";
import { ClickHouseError } from "@clickhouse/client";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * HOLD, DON'T DROP (2026-11-27): an insert ClickHouse keeps refusing for
 * overload is held - tried again, with its rows kept - instead of failing
 * once its quick retries are spent, when a telemetry queue job submitted it.
 * On 2026-11-27 ClickHouse refused metric inserts for an hour and every batch
 * that reached it was dropped after about half a minute of retries.
 *
 * The writer's clock and backoff sleep are injected: each sleep moves the
 * clock on by what it was asked to wait, so an hour of holding takes no time.
 * A case about what goes on while an insert is held ends each sleep itself
 * (ManualBackoff).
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

interface TestTarget extends FanInInsertTarget {
  insertJsonRows: jest.Mock;
}

type InsertImpl = (rows: Array<JSONObject>) => Promise<void>;

function makeTarget(tableName: string, impl: InsertImpl): TestTarget {
  return {
    model: { tableName },
    insertJsonRows: jest.fn(impl),
  };
}

function refused(code: string = "252"): ClickHouseError {
  return new ClickHouseError({
    message: `simulated refusal with code ${code}`,
    code,
    type: "SIMULATED",
  });
}

// Refuses `times` inserts, then takes them.
function refuseTimes(times: number, code: string = "252"): InsertImpl {
  let calls: number = 0;
  return async (): Promise<void> => {
    calls++;
    if (calls <= times) {
      throw refused(code);
    }
  };
}

const alwaysRefuse: InsertImpl = async (): Promise<void> => {
  throw refused();
};

function makeRows(count: number, offset: number = 0): Array<JSONObject> {
  const rows: Array<JSONObject> = [];
  for (let i: number = 0; i < count; i++) {
    rows.push({ seq: offset + i });
  }
  return rows;
}

function tick(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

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

/*
 * A writer on a fake clock: every backoff sleep moves the clock on by its
 * length. Not shutting down unless `isShuttingDown` says so.
 */
function makeWriter(overrides?: Partial<FanInWriterOptions>): {
  writer: TelemetryFanInWriter;
  clock: { nowMs: number };
  sleeps: Array<number>;
} {
  const clock: { nowMs: number } = { nowMs: 1_000_000 };
  const sleeps: Array<number> = [];

  const writer: TelemetryFanInWriter = new TelemetryFanInWriter({
    maxBatchRows: 2,
    maxWaitMs: 60_000,
    maxConcurrentInserts: 4,
    maxPendingRows: 1000,
    retryMaxAttempts: 3,
    retryBaseDelayMs: 250,
    retryMaxDelayMs: 10_000,
    holdMaxMs: 60 * 60 * 1000,
    holdRetryMaxDelayMs: 60_000,
    now: (): number => {
      return clock.nowMs;
    },
    sleep: async (ms: number): Promise<void> => {
      sleeps.push(ms);
      clock.nowMs += ms;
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

  return { writer, clock, sleeps };
}

// How long ManualBackoff.next() waits for the writer to begin a sleep.
const NEXT_BACKOFF_WITHIN_MS: number = 5_000;

/*
 * The writer's backoff sleeps, each lasting until the case ends it, for the
 * cases about what goes on while an insert is held: every try is made when
 * the case says (#13527). Those cases slept 2 ms of real time between tries
 * and looked a fixed 30 ms later for the insert to be held, which a busy CI
 * runner did not always keep: nothing was held yet, and the failed case's
 * insert, never let go, went on to be held during the next case and logged
 * its hold there, failing that case too. An insert whose case fails now
 * waits on a sleep that no one ends.
 */
class ManualBackoff {
  // Sleeps the writer is in that the case has not taken yet, oldest first.
  private untaken: Array<() => void> = [];
  // The case, waiting for the writer to begin a sleep.
  private takers: Array<(end: () => void) => void> = [];

  public sleep: () => Promise<void> = (): Promise<void> => {
    return new Promise<void>((end: () => void) => {
      const taker: ((end: () => void) => void) | undefined =
        this.takers.shift();
      if (taker) {
        taker(end);
      } else {
        this.untaken.push(end);
      }
    });
  };

  /*
   * Resolves once the writer is in a backoff sleep, after a try that was
   * refused, with what ends the sleep. A writer that works begins it before
   * any timer fires, however busy the machine: its tries are refused at
   * once, so only promise jobs lie between them. The deadline only makes a
   * writer that never sleeps again fail the case promptly, rather than at
   * the 60 s test timeout.
   */
  public async next(): Promise<() => void> {
    const started: (() => void) | undefined = this.untaken.shift();
    if (started) {
      return started;
    }

    let fail: (err: Error) => void = () => {};
    const taken: Promise<() => void> = new Promise<() => void>(
      (resolve: (end: () => void) => void, reject: (err: Error) => void) => {
        this.takers.push(resolve);
        fail = reject;
      },
    );
    const deadline: ReturnType<typeof setTimeout> = setTimeout(() => {
      fail(
        new Error(
          `The writer began no backoff sleep within ${NEXT_BACKOFF_WITHIN_MS} ms.`,
        ),
      );
    }, NEXT_BACKOFF_WITHIN_MS);

    try {
      return await taken;
    } finally {
      clearTimeout(deadline);
    }
  }

  // Waits for the writer's next backoff sleep, and ends it: it tries again.
  public async endNext(): Promise<void> {
    const end: () => void = await this.next();
    end();
  }
}

// Submits as a telemetry queue job does: where its rows may be held.
function submitAsTelemetryJob(
  writer: TelemetryFanInWriter,
  target: TestTarget,
  rows: Array<JSONObject>,
  options?: Parameters<TelemetryFanInWriter["submit"]>[2],
): Promise<FanInSubmitResult> {
  return runWhereRowsMayBeHeld(() => {
    return writer.submit(target, rows, options);
  });
}

let backpressureRecord: jest.SpyInstance;

beforeEach(() => {
  backpressureRecord = jest
    .spyOn(TelemetryInsertBackpressure, "record")
    .mockImplementation(() => {
      return undefined;
    });
  jest.clearAllMocks();
});

afterEach(() => {
  backpressureRecord.mockRestore();
});

describe("FanInHoldContext", () => {
  test("rows may be held only inside runWhereRowsMayBeHeld", async () => {
    expect(mayRowsBeHeld()).toBe(false);

    const inside: boolean = await runWhereRowsMayBeHeld(async () => {
      await tick(1);
      return mayRowsBeHeld();
    });

    expect(inside).toBe(true);
    expect(mayRowsBeHeld()).toBe(false);
  });
});

describe("holding an insert ClickHouse keeps refusing", () => {
  test("a telemetry job's rows are held past the quick retries and stored once ClickHouse takes them", async () => {
    const { writer } = makeWriter();
    // Refused 12 times - four times the quick retries - then taken.
    const target: TestTarget = makeTarget("MetricItemV3", refuseTimes(12));

    const result: FanInSubmitResult = await submitAsTelemetryJob(
      writer,
      target,
      makeRows(2),
    );

    await expect(result.flushed).resolves.toBeUndefined();
    expect(target.insertJsonRows).toHaveBeenCalledTimes(13);
    expect(writer.getHeldInsertCounts()).toEqual({});
  });

  test("rows submitted outside a telemetry job keep the quick retries and fail as before", async () => {
    const { writer } = makeWriter();
    const target: TestTarget = makeTarget("MetricItemV3", alwaysRefuse);

    const result: FanInSubmitResult = await writer.submit(target, makeRows(2));
    const err: Error = await captureRejection(result.flushed);

    expect(err).toBeInstanceOf(FanInInsertError);
    expect(err).not.toBeInstanceOf(FanInHoldInterruptedError);
    expect(target.insertJsonRows).toHaveBeenCalledTimes(3);
  });

  test("the writer tier's coalesced and tokened submissions are never held, so the worker that sent them holds", async () => {
    const { writer } = makeWriter();
    const coalesced: TestTarget = makeTarget("LogItemV3", alwaysRefuse);
    const tokened: TestTarget = makeTarget("SpanItemV3", alwaysRefuse);

    const coalescedResult: FanInSubmitResult = await submitAsTelemetryJob(
      writer,
      coalesced,
      makeRows(2),
      { coalesce: true, dedupToken: "worker-group-1" },
    );
    const tokenedResult: FanInSubmitResult = await submitAsTelemetryJob(
      writer,
      tokened,
      makeRows(2),
      { dedupToken: "sync-token" },
    );

    await expect(
      captureRejection(coalescedResult.flushed),
    ).resolves.toBeInstanceOf(FanInInsertError);
    await expect(
      captureRejection(tokenedResult.flushed),
    ).resolves.toBeInstanceOf(FanInInsertError);
    expect(coalesced.insertJsonRows).toHaveBeenCalledTimes(3);
    expect(tokened.insertJsonRows).toHaveBeenCalledTimes(3);
  });

  test("mayBeHeld: true holds rows submitted outside a telemetry job", async () => {
    const { writer } = makeWriter();
    const target: TestTarget = makeTarget("MetricItemV3", refuseTimes(5));

    const result: FanInSubmitResult = await writer.submit(target, makeRows(2), {
      mayBeHeld: true,
    });

    await expect(result.flushed).resolves.toBeUndefined();
    expect(target.insertJsonRows).toHaveBeenCalledTimes(6);
  });

  test("an insert ClickHouse rejects for what it holds - not for overload - is never held", async () => {
    const { writer } = makeWriter();
    // 60 UNKNOWN_TABLE: retrying it cannot help.
    const target: TestTarget = makeTarget(
      "MetricItemV3",
      refuseTimes(100, "60"),
    );

    const result: FanInSubmitResult = await submitAsTelemetryJob(
      writer,
      target,
      makeRows(2),
    );
    const err: Error = await captureRejection(result.flushed);

    expect(err).toBeInstanceOf(FanInInsertError);
    expect(isStorageRefusal(err)).toBe(false);
    expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
  });

  test("a writer-tier refusal (503, TransientInsertError) is held at the worker", async () => {
    const { writer } = makeWriter();
    let calls: number = 0;
    writer.setInsertTransport(async (): Promise<void> => {
      calls++;
      if (calls <= 8) {
        throw new TransientInsertError("writer tier answered 503");
      }
    });
    const target: TestTarget = makeTarget("MetricItemV3", async () => {
      // the transport delivers, not the target
    });

    const result: FanInSubmitResult = await submitAsTelemetryJob(
      writer,
      target,
      makeRows(2),
    );

    await expect(result.flushed).resolves.toBeUndefined();
    expect(calls).toBe(9);
  });

  test("a held insert waits longer between tries, never more than holdRetryMaxDelayMs", async () => {
    const { writer, sleeps } = makeWriter({
      holdRetryMaxDelayMs: 30_000,
    });
    const target: TestTarget = makeTarget("MetricItemV3", refuseTimes(20));

    const result: FanInSubmitResult = await submitAsTelemetryJob(
      writer,
      target,
      makeRows(2),
    );
    await result.flushed;

    expect(sleeps.length).toBe(20);
    // The quick retries stay under retryMaxDelayMs.
    for (const ms of sleeps.slice(0, 2)) {
      expect(ms).toBeLessThanOrEqual(10_000);
    }
    for (const ms of sleeps) {
      expect(ms).toBeGreaterThan(0);
      expect(ms).toBeLessThanOrEqual(30_000);
    }
  });

  test("a hold ClickHouse is still refusing after holdMaxMs fails, as a storage refusal", async () => {
    const { writer, clock } = makeWriter({
      holdMaxMs: 10 * 60 * 1000,
      holdRetryMaxDelayMs: 60_000,
    });
    const startedAtMs: number = clock.nowMs;
    const target: TestTarget = makeTarget("MetricItemV3", alwaysRefuse);

    const result: FanInSubmitResult = await submitAsTelemetryJob(
      writer,
      target,
      makeRows(2),
    );
    const err: Error = await captureRejection(result.flushed);

    expect(err).toBeInstanceOf(FanInInsertError);
    expect(err).not.toBeInstanceOf(FanInHoldInterruptedError);
    expect(isStorageRefusal(err)).toBe(true);
    // Held for its ten minutes, and no longer than a try past them.
    expect(clock.nowMs - startedAtMs).toBeGreaterThanOrEqual(10 * 60 * 1000);
    expect(clock.nowMs - startedAtMs).toBeLessThan(10 * 60 * 1000 + 70_000);
    expect(writer.getHeldInsertCounts()).toEqual({});
  });

  test("holdMaxMs 0 holds nothing", async () => {
    const { writer } = makeWriter({ holdMaxMs: 0 });
    const target: TestTarget = makeTarget("MetricItemV3", alwaysRefuse);

    const result: FanInSubmitResult = await submitAsTelemetryJob(
      writer,
      target,
      makeRows(2),
    );

    await expect(captureRejection(result.flushed)).resolves.toBeInstanceOf(
      FanInInsertError,
    );
    expect(target.insertJsonRows).toHaveBeenCalledTimes(3);
  });

  test("a hold stops when the process starts shutting down, and says so (FanInHoldInterruptedError)", async () => {
    const target: TestTarget = makeTarget("MetricItemV3", alwaysRefuse);
    const { writer } = makeWriter({
      isShuttingDown: (): boolean => {
        return target.insertJsonRows.mock.calls.length >= 6;
      },
    });

    const result: FanInSubmitResult = await submitAsTelemetryJob(
      writer,
      target,
      makeRows(2),
    );
    const err: Error = await captureRejection(result.flushed);

    expect(err).toBeInstanceOf(FanInHoldInterruptedError);
    expect(isFanInHoldInterrupted(err)).toBe(true);
    expect(target.insertJsonRows).toHaveBeenCalledTimes(6);
    expect(writer.getHeldInsertCounts()).toEqual({});
  });

  test("a shutdown that begins while a held insert waits ends the wait at once", async () => {
    let signalShutdown: () => void = () => {};
    const shutdownStarted: Promise<void> = new Promise<void>(
      (resolve: () => void) => {
        signalShutdown = resolve;
      },
    );
    let shuttingDown: boolean = false;
    const target: TestTarget = makeTarget("MetricItemV3", alwaysRefuse);
    const backoff: ManualBackoff = new ManualBackoff();

    const { writer } = makeWriter({
      // The case ends the quick retries' sleeps, never the held insert's wait.
      sleep: backoff.sleep,
      isShuttingDown: (): boolean => {
        return shuttingDown;
      },
      whenShuttingDown: (): Promise<void> => {
        return shutdownStarted;
      },
    });

    const result: FanInSubmitResult = await submitAsTelemetryJob(
      writer,
      target,
      makeRows(2),
    );

    // Its three quick tries, a sleep apart: then it is held, and waits.
    await backoff.endNext();
    await backoff.endNext();
    await backoff.next();
    expect(writer.getHeldInsertCounts()).toEqual({ MetricItemV3: 1 });

    shuttingDown = true;
    signalShutdown();

    await expect(captureRejection(result.flushed)).resolves.toBeInstanceOf(
      FanInHoldInterruptedError,
    );
    expect(writer.getHeldInsertCounts()).toEqual({});
  });

  test("a held insert lets go of its insert slot while it waits, so other tables' inserts go on", async () => {
    let releaseHold: boolean = false;
    const held: TestTarget = makeTarget("MetricItemV3", async () => {
      if (!releaseHold) {
        throw refused();
      }
    });
    const other: TestTarget = makeTarget("LogItemV3", async () => {
      // ClickHouse takes this table
    });

    const backoff: ManualBackoff = new ManualBackoff();
    const { writer } = makeWriter({
      maxConcurrentInserts: 1,
      // Sleeps the case ends, so the other table's batch can take the slot.
      sleep: backoff.sleep,
    });

    const heldResult: FanInSubmitResult = await submitAsTelemetryJob(
      writer,
      held,
      makeRows(2),
    );

    // Its three quick tries, a sleep apart: then it is held, and waits.
    await backoff.endNext();
    await backoff.endNext();
    const endHeldWait: () => void = await backoff.next();
    expect(writer.getHeldInsertCounts()).toEqual({ MetricItemV3: 1 });

    const otherResult: FanInSubmitResult = await submitAsTelemetryJob(
      writer,
      other,
      makeRows(2, 100),
    );

    await expect(otherResult.flushed).resolves.toBeUndefined();

    releaseHold = true;
    endHeldWait();
    await expect(heldResult.flushed).resolves.toBeUndefined();
    expect(writer.getStats().activeInserts).toBe(0);
  });

  test("once an insert into a table is held, the next ones go straight to the held pace", async () => {
    let refusing: boolean = true;
    const target: TestTarget = makeTarget("MetricItemV3", async () => {
      if (refusing) {
        throw refused();
      }
    });
    const backoff: ManualBackoff = new ManualBackoff();
    const { writer } = makeWriter({
      sleep: backoff.sleep,
    });

    const first: FanInSubmitResult = await submitAsTelemetryJob(
      writer,
      target,
      makeRows(2),
    );
    // Its three quick tries, a sleep apart: then it is held, and waits.
    await backoff.endNext();
    await backoff.endNext();
    const endFirstWait: () => void = await backoff.next();
    expect(writer.getHeldInsertCounts()).toEqual({ MetricItemV3: 1 });

    const second: FanInSubmitResult = await submitAsTelemetryJob(
      writer,
      target,
      makeRows(2, 100),
    );
    // Its first try refused, it waits too.
    const endSecondWait: () => void = await backoff.next();

    const holdWarnings: Array<{ attempt: number }> = (
      logger.warn as jest.Mock
    ).mock.calls
      .filter((call: Array<unknown>) => {
        return String(call[0]).includes("keeps refusing inserts into");
      })
      .map((call: Array<unknown>) => {
        return call[1] as { attempt: number };
      });

    // The first was held after its three quick tries, the second at once.
    expect(
      holdWarnings.map((meta: { attempt: number }) => {
        return meta.attempt;
      }),
    ).toEqual([3, 1]);

    refusing = false;
    endFirstWait();
    endSecondWait();
    await expect(first.flushed).resolves.toBeUndefined();
    await expect(second.flushed).resolves.toBeUndefined();
  });

  test("ClickHouse refusing a held insert keeps the autoscaler from counting the telemetry waiting for it", async () => {
    const { writer } = makeWriter();
    const target: TestTarget = makeTarget("MetricItemV3", refuseTimes(8));

    const result: FanInSubmitResult = await submitAsTelemetryJob(
      writer,
      target,
      makeRows(2),
    );
    await result.flushed;

    // Every refusal from the second try on, the held ones included.
    expect(backpressureRecord).toHaveBeenCalledTimes(7);
  });
});

describe("reading what the writer said through a job's error", () => {
  test("pushObservedAck keeps the writer's error under the service's wrapper", async () => {
    const pendingAcks: Array<Promise<void>> = [];
    const interrupted: FanInHoldInterruptedError =
      new FanInHoldInterruptedError({
        tableName: "MetricItemV3",
        attempts: 7,
        cause: refused(),
      });

    pushObservedAck(pendingAcks, Promise.reject(interrupted), (err: Error) => {
      return new Error(`Failed to flush metrics to ClickHouse: ${err.message}`);
    });

    const wrapped: Error = await captureRejection(pendingAcks[0]!);

    expect(wrapped).not.toBe(interrupted);
    expect((wrapped as { cause?: unknown }).cause).toBe(interrupted);
    expect(isFanInHoldInterrupted(wrapped)).toBe(true);
    expect(isStorageRefusal(wrapped)).toBe(true);
  });

  test("a storage refusal is one whose writer error wraps an overload, not any failure", () => {
    const overload: FanInInsertError = new FanInInsertError({
      tableName: "MetricItemV3",
      attempts: 6,
      cause: refused("241"),
    });
    const badRows: FanInInsertError = new FanInInsertError({
      tableName: "MetricItemV3",
      attempts: 1,
      cause: refused("27"),
    });

    expect(isStorageRefusal(overload)).toBe(true);
    expect(isStorageRefusal(badRows)).toBe(false);
    expect(isStorageRefusal(new Error("Database not connected"))).toBe(false);
    expect(isFanInHoldInterrupted(overload)).toBe(false);
  });

  test("an error chain is read through cause, causeError and an AggregateError's errors, and a cycle ends it", () => {
    const inner: Error = new Error("inner");
    const loop: Error & { cause?: unknown } = new Error("loop");
    loop.cause = loop;
    // An AggregateError, as the chain reads it: its `errors`.
    const aggregate: Error & { errors: Array<unknown> } = Object.assign(
      new Error("both"),
      { errors: [loop, inner] },
    );

    expect(
      findInErrorChain(aggregate, (candidate: unknown): boolean => {
        return candidate === inner;
      }),
    ).toBe(inner);
    expect(
      findInErrorChain(loop, (): boolean => {
        return false;
      }),
    ).toBeNull();
  });
});

describe("hold settings", () => {
  const keys: Array<string> = [
    "TELEMETRY_FANIN_HOLD_MAX_MS",
    "TELEMETRY_FANIN_HOLD_RETRY_MAX_DELAY_MS",
  ];
  const saved: Record<string, string | undefined> = {};

  beforeEach(() => {
    for (const key of keys) {
      saved[key] = process.env[key];
      delete process.env[key];
    }
  });

  afterEach(() => {
    for (const key of keys) {
      if (saved[key] === undefined) {
        delete process.env[key];
      } else {
        process.env[key] = saved[key];
      }
    }
  });

  test("an hour's hold, tried again at most a minute apart, by default", () => {
    const options: FanInWriterOptions = readFanInWriterOptionsFromEnv();

    expect(DEFAULT_FANIN_HOLD_MAX_MS).toBe(60 * 60 * 1000);
    expect(DEFAULT_FANIN_HOLD_RETRY_MAX_DELAY_MS).toBe(60 * 1000);
    expect(options.holdMaxMs).toBe(DEFAULT_FANIN_HOLD_MAX_MS);
    expect(options.holdRetryMaxDelayMs).toBe(
      DEFAULT_FANIN_HOLD_RETRY_MAX_DELAY_MS,
    );
  });

  test("TELEMETRY_FANIN_HOLD_MAX_MS=0 turns holding off; nonsense keeps the default", () => {
    process.env["TELEMETRY_FANIN_HOLD_MAX_MS"] = "0";
    expect(readFanInWriterOptionsFromEnv().holdMaxMs).toBe(0);

    process.env["TELEMETRY_FANIN_HOLD_MAX_MS"] = "soon";
    expect(readFanInWriterOptionsFromEnv().holdMaxMs).toBe(
      DEFAULT_FANIN_HOLD_MAX_MS,
    );

    process.env["TELEMETRY_FANIN_HOLD_RETRY_MAX_DELAY_MS"] = "5000";
    expect(readFanInWriterOptionsFromEnv().holdRetryMaxDelayMs).toBe(5000);
  });
});
