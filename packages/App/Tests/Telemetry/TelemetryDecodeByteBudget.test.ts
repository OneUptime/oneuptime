import {
  DEFAULT_COMPRESSED_DECODE_ESTIMATE_BYTES,
  DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES,
  DEFAULT_UNCOMPRESSED_DECODE_ESTIMATE_BYTES,
  DecodeByteLease,
  TelemetryDecodeBudgetTimeoutError,
  TelemetryDecodeByteBudget,
  estimateDecodedPayloadBytes,
  estimateInitialDecodeBytes,
  readTelemetryDecodeMaxInflightBytesFromEnv,
} from "../../FeatureSet/Telemetry/Utils/TelemetryDecodeByteBudget";
import { MAX_DECOMPRESSED_OTLP_BODY_BYTES } from "../../FeatureSet/Telemetry/Utils/OtelPayloadDecoder";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

function waitMs(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

describe("TelemetryDecodeByteBudget (#11739)", () => {
  const savedEnv: string | undefined =
    process.env["TELEMETRY_DECODE_MAX_INFLIGHT_BYTES"];

  afterEach(() => {
    jest.restoreAllMocks();
    if (savedEnv === undefined) {
      delete process.env["TELEMETRY_DECODE_MAX_INFLIGHT_BYTES"];
    } else {
      process.env["TELEMETRY_DECODE_MAX_INFLIGHT_BYTES"] = savedEnv;
    }
  });

  test("readTelemetryDecodeMaxInflightBytesFromEnv defaults to 256 MiB and validates overrides", () => {
    delete process.env["TELEMETRY_DECODE_MAX_INFLIGHT_BYTES"];
    expect(readTelemetryDecodeMaxInflightBytesFromEnv()).toBe(
      DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES,
    );

    process.env["TELEMETRY_DECODE_MAX_INFLIGHT_BYTES"] = String(
      128 * 1024 * 1024,
    );
    expect(readTelemetryDecodeMaxInflightBytesFromEnv()).toBe(
      128 * 1024 * 1024,
    );

    for (const invalid of ["0", "-100", "abc", ""]) {
      process.env["TELEMETRY_DECODE_MAX_INFLIGHT_BYTES"] = invalid;
      expect(readTelemetryDecodeMaxInflightBytesFromEnv()).toBe(
        DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES,
      );
    }
  });

  test("caps concurrent decompressed payload bytes across parallel jobs and drains to zero", async () => {
    const MIB: number = 1024 * 1024;
    const budget: TelemetryDecodeByteBudget = new TelemetryDecodeByteBudget(
      100 * MIB,
    );

    let peakBytes: number = 0;
    let peakActive: number = 0;
    let active: number = 0;

    const tasks: Array<Promise<number>> = Array.from(
      { length: 8 },
      (_: unknown, idx: number): Promise<number> => {
        return budget.run(40 * MIB, async (): Promise<number> => {
          active++;
          peakActive = Math.max(peakActive, active);
          peakBytes = Math.max(peakBytes, budget.inFlightBytes);
          await waitMs(10);
          active--;
          return idx;
        });
      },
    );

    const results: Array<number> = await Promise.all(tasks);
    expect(results).toEqual([0, 1, 2, 3, 4, 5, 6, 7]);
    expect(peakActive).toBe(2); // 2 * 40 MiB = 80 MiB <= 100 MiB
    expect(peakBytes).toBe(80 * MIB);
    expect(budget.inFlightBytes).toBe(0);
    expect(budget.waitingCount).toBe(0);
  });

  test("preserves FIFO ordering so large waiters are never starved by smaller arrivals", async () => {
    const budget: TelemetryDecodeByteBudget = new TelemetryDecodeByteBudget(
      100,
    );
    const order: Array<string> = [];

    const first: DecodeByteLease = await budget.acquire(60);
    expect(budget.inFlightBytes).toBe(60);

    // Needs 80 bytes -> must wait until first releases.
    const largePromise: Promise<DecodeByteLease> = budget
      .acquire(80)
      .then((lease: DecodeByteLease) => {
        order.push("large");
        return lease;
      });

    // Fits in the remaining 40 bytes, but queues behind `large` (strict FIFO).
    const smallPromise: Promise<DecodeByteLease> = budget
      .acquire(20)
      .then((lease: DecodeByteLease) => {
        order.push("small");
        return lease;
      });

    expect(budget.waitingCount).toBe(2);

    first.release();
    const [large, small]: [DecodeByteLease, DecodeByteLease] =
      await Promise.all([largePromise, smallPromise]);

    expect(order).toEqual(["large", "small"]);
    expect(budget.inFlightBytes).toBe(100);

    large.release();
    small.release();
    expect(budget.inFlightBytes).toBe(0);
    expect(budget.waitingCount).toBe(0);
  });

  test("allows a single payload larger than maxBytes when idle without deadlocking, while blocking concurrent callers", async () => {
    const budget: TelemetryDecodeByteBudget = new TelemetryDecodeByteBudget(
      100,
    );

    const huge: DecodeByteLease = await budget.acquire(250);
    expect(budget.inFlightBytes).toBe(250);

    let secondAcquired: boolean = false;
    const secondPromise: Promise<DecodeByteLease> = budget
      .acquire(10)
      .then((lease: DecodeByteLease) => {
        secondAcquired = true;
        return lease;
      });

    await waitMs(15);
    expect(secondAcquired).toBe(false);
    expect(budget.waitingCount).toBe(1);

    huge.release();
    const second: DecodeByteLease = await secondPromise;
    expect(secondAcquired).toBe(true);
    expect(budget.inFlightBytes).toBe(10);

    second.release();
    expect(budget.inFlightBytes).toBe(0);
  });

  test("lease.adjust immediately frees unused headroom and wakes queued waiters", async () => {
    const budget: TelemetryDecodeByteBudget = new TelemetryDecodeByteBudget(
      100,
    );

    const first: DecodeByteLease = await budget.acquire(80);
    let secondWoke: boolean = false;
    const secondPromise: Promise<DecodeByteLease> = budget
      .acquire(50)
      .then((lease: DecodeByteLease) => {
        secondWoke = true;
        return lease;
      });

    await waitMs(10);
    expect(secondWoke).toBe(false);

    // Actual decoded payload was only 10 bytes -> frees 70 bytes -> second (50) wakes immediately!
    first.adjust(10);
    const second: DecodeByteLease = await secondPromise;
    expect(secondWoke).toBe(true);
    expect(first.bytes).toBe(10);
    expect(budget.inFlightBytes).toBe(60);

    // Double release is idempotent and never corrupts accounting.
    first.release();
    first.release();
    second.release();
    expect(budget.inFlightBytes).toBe(0);
  });

  test("always releases budget on thrown error inside run() and wakes queued waiters", async () => {
    const budget: TelemetryDecodeByteBudget = new TelemetryDecodeByteBudget(
      100,
    );

    let firstRunning: () => void = () => {};
    const started: Promise<void> = new Promise<void>((resolve: () => void) => {
      firstRunning = resolve;
    });

    const failing: Promise<void> = budget.run(
      90,
      async (lease: DecodeByteLease): Promise<void> => {
        firstRunning();
        lease.adjust(95);
        await waitMs(15);
        throw new Error("corrupt protobuf");
      },
    );

    await started;
    const queued: Promise<string> = budget.run(
      90,
      async (): Promise<string> => {
        return "recovered";
      },
    );

    await expect(failing).rejects.toThrow("corrupt protobuf");
    await expect(queued).resolves.toBe("recovered");
    expect(budget.inFlightBytes).toBe(0);
    expect(budget.waitingCount).toBe(0);
  });

  test("acquire timeout rejects cleanly, leaks zero bytes, and unblocks smaller waiters behind it", async () => {
    const budget: TelemetryDecodeByteBudget = new TelemetryDecodeByteBudget(
      100,
    );

    const holder: DecodeByteLease = await budget.acquire(70);

    // Needs 50 bytes -> will time out after 20ms.
    const timedOut: Promise<DecodeByteLease> = budget.acquire(50, {
      timeoutMs: 20,
    });

    // Needs 25 bytes (fits in remaining 30) -> queued behind the 50-byte waiter!
    let smallerAdmitted: boolean = false;
    const smallerPromise: Promise<DecodeByteLease> = budget
      .acquire(25)
      .then((lease: DecodeByteLease) => {
        smallerAdmitted = true;
        return lease;
      });

    await expect(timedOut).rejects.toBeInstanceOf(
      TelemetryDecodeBudgetTimeoutError,
    );

    // Once the 50-byte head waiter timed out, the 25-byte waiter behind it wakes immediately!
    const smaller: DecodeByteLease = await smallerPromise;
    expect(smallerAdmitted).toBe(true);
    expect(budget.inFlightBytes).toBe(95);
    expect(budget.waitingCount).toBe(0);

    holder.release();
    smaller.release();
    expect(budget.inFlightBytes).toBe(0);
  });

  test("estimateInitialDecodeBytes prefers exact hints and falls back by encoding", () => {
    expect(
      estimateInitialDecodeBytes({
        ingestBytes: 123_456,
        bodyEncoding: "gzip",
      }),
    ).toBe(123_456);

    expect(
      estimateInitialDecodeBytes({
        ingestBytes: MAX_DECOMPRESSED_OTLP_BODY_BYTES * 4,
      }),
    ).toBe(MAX_DECOMPRESSED_OTLP_BODY_BYTES);

    expect(
      estimateInitialDecodeBytes({
        ingestionBudgetCharge: {
          countedBytes: 500_000,
        } as never,
        bodyEncoding: "gzip",
      }),
    ).toBe(500_000);

    expect(estimateInitialDecodeBytes({ bodyEncoding: "gzip" })).toBe(
      DEFAULT_COMPRESSED_DECODE_ESTIMATE_BYTES,
    );

    expect(estimateInitialDecodeBytes({ bodyEncoding: "none" })).toBe(
      DEFAULT_UNCOMPRESSED_DECODE_ESTIMATE_BYTES,
    );
  });

  test("estimateDecodedPayloadBytes measures nested OTLP bodies without calling JSON.stringify", () => {
    const stringifySpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      JSON,
      "stringify",
    );

    const small: number = estimateDecodedPayloadBytes({ resourceLogs: [] });
    const large: number = estimateDecodedPayloadBytes({
      resourceLogs: [
        {
          resource: { attributes: [] },
          scopeLogs: [
            {
              logRecords: Array.from({ length: 100 }, () => {
                return {
                  body: { stringValue: "x".repeat(500) },
                  attributes: [
                    { key: "k", value: { stringValue: "v".repeat(200) } },
                  ],
                };
              }),
            },
          ],
        },
      ],
    });

    expect(stringifySpy).not.toHaveBeenCalled();
    expect(small).toBeGreaterThan(0);
    expect(small).toBeLessThan(100);
    expect(large).toBeGreaterThan(50_000);
  });
});
