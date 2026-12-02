process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "super-secret-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import ProbeResponseBatcher from "../../../Utils/Monitors/ProbeResponseBatcher";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import ObjectID from "Common/Types/ObjectID";
import ProbeMonitorResponse from "Common/Types/Probe/ProbeMonitorResponse";
import Sleep from "Common/Types/Sleep";
import API from "Common/Utils/API";
import APIException from "Common/Types/Exception/ApiException";
import GracefulShutdown, {
  ShutdownPriority,
} from "Common/Server/Utils/GracefulShutdown";
import logger from "Common/Server/Utils/Logger";

function makeResponse(
  index: number,
  bodyOverride?: string,
): ProbeMonitorResponse {
  return {
    monitorId: ObjectID.generate(),
    projectId: ObjectID.generate(),
    monitorStepId: new ObjectID(
      `00000000-0000-4000-8000-${String(index).padStart(12, "0")}`,
    ),
    probeId: new ObjectID("11111111-2222-3333-4444-555555555555"),
    monitoredAt: new Date("2026-11-29T12:00:00Z"),
    isOnline: true,
    failureCause: "",
    responseBody: bodyOverride ?? `ok-${index}`,
  };
}

describe("ProbeResponseBatcher", () => {
  // eslint-disable-next-line @typescript-eslint/typedef
  let fetchSpy = jest.spyOn(API, "fetch");
  let sleepSpy: SpyInstance<typeof Sleep.sleep>;
  let shutdownSpy: SpyInstance<typeof GracefulShutdown.registerHandler>;

  beforeEach(() => {
    ProbeResponseBatcher.resetForTesting();
    fetchSpy = jest
      .spyOn(API, "fetch")
      .mockResolvedValue(new HTTPResponse(200, { accepted: 1 }, {}) as never);
    sleepSpy = jest.spyOn(Sleep, "sleep").mockResolvedValue(undefined);
    shutdownSpy = jest
      .spyOn(GracefulShutdown, "registerHandler")
      .mockImplementation(() => {});
    jest.spyOn(logger, "warn").mockImplementation(() => {});
    jest.spyOn(logger, "error").mockImplementation(() => {});
  });

  afterEach(() => {
    ProbeResponseBatcher.resetForTesting();
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  test("flushes immediately once batchSize is reached and sends one POST /probe/response/ingest-batch", async () => {
    ProbeResponseBatcher.configure({
      batchSize: 3,
      flushIntervalMs: 60_000,
    });

    const p1: Promise<void> = ProbeResponseBatcher.enqueue({
      result: makeResponse(1),
      what: "monitor 1",
    });
    const p2: Promise<void> = ProbeResponseBatcher.enqueue({
      result: makeResponse(2),
      what: "monitor 2",
    });

    expect(fetchSpy).not.toHaveBeenCalled();
    expect(ProbeResponseBatcher.getPendingCount()).toBe(2);

    const p3: Promise<void> = ProbeResponseBatcher.enqueue({
      result: makeResponse(3),
      what: "monitor 3",
    });

    await Promise.all([p1, p2, p3]);

    expect(fetchSpy).toHaveBeenCalledTimes(1);
    const request: Parameters<typeof API.fetch>[0] = fetchSpy.mock.calls[0]![0];
    expect(request.method).toBe(HTTPMethod.POST);
    expect(request.url.toString()).toBe(
      "https://oneuptime.example.com/probe-ingest/probe/response/ingest-batch",
    );
    expect(
      (request.data as Record<string, unknown>)["probeMonitorResponses"],
    ).toHaveLength(3);
  });

  test("flushes partial batches on flushIntervalMs timer", async () => {
    jest.useFakeTimers({ doNotFake: ["performance"] });

    ProbeResponseBatcher.configure({
      batchSize: 50,
      flushIntervalMs: 300,
    });

    const pending: Promise<void> = ProbeResponseBatcher.enqueue({
      result: makeResponse(1),
      what: "monitor 1",
    });

    expect(fetchSpy).not.toHaveBeenCalled();
    jest.advanceTimersByTime(299);
    expect(fetchSpy).not.toHaveBeenCalled();

    jest.advanceTimersByTime(1);
    await pending;

    expect(fetchSpy).toHaveBeenCalledTimes(1);
  });

  test("splits large payloads early when estimated bytes exceed maxBatchBytes", async () => {
    ProbeResponseBatcher.configure({
      batchSize: 50,
      flushIntervalMs: 60_000,
      maxBatchBytes: 2_000,
    });

    const p1: Promise<void> = ProbeResponseBatcher.enqueue({
      result: makeResponse(1, "a".repeat(1_500)),
      what: "monitor 1",
    });
    const p2: Promise<void> = ProbeResponseBatcher.enqueue({
      result: makeResponse(2, "b".repeat(1_500)),
      what: "monitor 2",
    });

    await Promise.all([p1, p2]);

    // Total bytes exceed 2,000, so the two screenshots flush in separate requests.
    expect(fetchSpy).toHaveBeenCalledTimes(2);
    expect(
      (fetchSpy.mock.calls[0]![0].data as Record<string, unknown>)[
        "probeMonitorResponses"
      ],
    ).toHaveLength(1);
    expect(
      (fetchSpy.mock.calls[1]![0].data as Record<string, unknown>)[
        "probeMonitorResponses"
      ],
    ).toHaveLength(1);
  });

  test("enforces maxQueueSize cap to bound memory under sustained backpressure", async () => {
    let releaseFirstFlush: () => void = (): void => {};
    fetchSpy.mockImplementationOnce(() => {
      return new Promise<HTTPResponse<never>>(
        (resolve: (value: HTTPResponse<never>) => void) => {
          releaseFirstFlush = (): void => {
            resolve(new HTTPResponse(200, {}, {}) as never);
          };
        },
      ) as never;
    });

    ProbeResponseBatcher.configure({
      batchSize: 1,
      flushIntervalMs: 60_000,
      maxQueueSize: 2,
      maxConcurrentFlushes: 1,
    });

    // Item 1 immediately enters the single in-flight slot.
    const p1: Promise<void> = ProbeResponseBatcher.enqueue({
      result: makeResponse(1),
      what: "monitor 1",
    });
    // Items 2 and 3 fill the pending queue to maxQueueSize (2).
    const p2: Promise<void> = ProbeResponseBatcher.enqueue({
      result: makeResponse(2),
      what: "monitor 2",
    });
    const p3: Promise<void> = ProbeResponseBatcher.enqueue({
      result: makeResponse(3),
      what: "monitor 3",
    });

    // Item 4 exceeds maxQueueSize and is rejected immediately without leaking probeKey.
    await expect(
      ProbeResponseBatcher.enqueue({
        result: makeResponse(4),
        what: "monitor 4",
      }),
    ).rejects.toThrow("Probe ingest buffer is full");

    releaseFirstFlush();
    await Promise.all([p1, p2, p3]);
  });

  test("retries on HTTP 503 and 429 respecting Retry-After with jitter", async () => {
    ProbeResponseBatcher.configure({
      batchSize: 1,
      flushIntervalMs: 0,
      maxRetries: 3,
      maxRetryDelayMs: 10_000,
      random: (): number => {
        return 0.5;
      },
    });

    fetchSpy
      .mockResolvedValueOnce(
        new HTTPErrorResponse(
          503,
          { message: "queue busy" },
          { "retry-after": "2" },
        ) as never,
      )
      .mockResolvedValueOnce(
        new HTTPErrorResponse(
          429,
          { message: "slow down" },
          { "retry-after": "4" },
        ) as never,
      )
      .mockResolvedValueOnce(
        new HTTPResponse(200, { accepted: 1 }, {}) as never,
      );

    await ProbeResponseBatcher.enqueue({
      result: makeResponse(1),
      what: "monitor 1",
    });

    expect(fetchSpy).toHaveBeenCalledTimes(3);
    expect(sleepSpy).toHaveBeenCalledTimes(2);
    // Retry-After 2s + (2000 * 0.25 * 0.5 = 250ms) = 2250ms
    expect(sleepSpy.mock.calls[0]![0]).toBe(2_250);
    // Retry-After 4s + (4000 * 0.25 * 0.5 = 500ms) = 4500ms
    expect(sleepSpy.mock.calls[1]![0]).toBe(4_500);
  });

  test.each([404, 405])(
    "automatically falls back to POST /probe/response/ingest on HTTP %i and remembers fallback until TTL expires",
    async (statusCode: number) => {
      let currentNow: number = 1_000_000;
      ProbeResponseBatcher.configure({
        batchSize: 2,
        flushIntervalMs: 60_000,
        batchFallbackTtlMs: 60_000,
        now: (): number => {
          return currentNow;
        },
      });

      fetchSpy
        .mockResolvedValueOnce(
          new HTTPErrorResponse(
            statusCode,
            { message: "Not Found" },
            {},
          ) as never,
        )
        .mockResolvedValue(new HTTPResponse(200, {}, {}) as never);

      await Promise.all([
        ProbeResponseBatcher.enqueue({
          result: makeResponse(1),
          what: "monitor 1",
        }),
        ProbeResponseBatcher.enqueue({
          result: makeResponse(2),
          what: "monitor 2",
        }),
      ]);

      expect(ProbeResponseBatcher.isBatchFallbackActive()).toBe(true);
      // 1 batch attempt + 2 fallback single-item POSTs.
      expect(fetchSpy).toHaveBeenCalledTimes(3);
      expect(fetchSpy.mock.calls[0]![0].url.toString()).toContain(
        "/probe/response/ingest-batch",
      );
      expect(fetchSpy.mock.calls[1]![0].url.toString()).toMatch(
        /\/probe\/response\/ingest$/,
      );
      expect(fetchSpy.mock.calls[2]![0].url.toString()).toMatch(
        /\/probe\/response\/ingest$/,
      );

      // Within TTL: goes straight to /probe/response/ingest without trying ingest-batch.
      ProbeResponseBatcher.configure({ batchSize: 1 });
      fetchSpy.mockClear();
      await ProbeResponseBatcher.enqueue({
        result: makeResponse(3),
        what: "monitor 3",
      });
      expect(fetchSpy).toHaveBeenCalledTimes(1);
      expect(fetchSpy.mock.calls[0]![0].url.toString()).toMatch(
        /\/probe\/response\/ingest$/,
      );

      // After TTL expires: automatically probes /probe/response/ingest-batch again.
      currentNow += 60_001;
      expect(ProbeResponseBatcher.isBatchFallbackActive()).toBe(false);
      fetchSpy.mockClear();
      await ProbeResponseBatcher.enqueue({
        result: makeResponse(4),
        what: "monitor 4",
      });
      expect(fetchSpy).toHaveBeenCalledTimes(1);
      expect(fetchSpy.mock.calls[0]![0].url.toString()).toContain(
        "/probe/response/ingest-batch",
      );
    },
  );

  test("isolates malformed items on HTTP 400 by retrying items individually", async () => {
    ProbeResponseBatcher.configure({
      batchSize: 2,
      flushIntervalMs: 60_000,
      maxRetries: 0,
    });

    fetchSpy.mockImplementation(
      async (request: Parameters<typeof API.fetch>[0]) => {
        if (request.url.toString().endsWith("/probe/response/ingest-batch")) {
          return new HTTPErrorResponse(
            400,
            { message: "bad item" },
            {},
          ) as never;
        }

        const single: ProbeMonitorResponse = (
          request.data as Record<string, unknown>
        )["probeMonitorResponse"] as ProbeMonitorResponse;

        if (single.responseBody === "bad-item") {
          return new HTTPErrorResponse(
            400,
            { message: "bad item" },
            {},
          ) as never;
        }

        return new HTTPResponse(200, {}, {}) as never;
      },
    );

    const pGood: Promise<void> = ProbeResponseBatcher.enqueue({
      result: makeResponse(1, "good-item"),
      what: "monitor 1",
    });
    const pBad: Promise<void> = ProbeResponseBatcher.enqueue({
      result: makeResponse(2, "bad-item"),
      what: "monitor 2",
    });

    await expect(pGood).resolves.toBeUndefined();
    await expect(pBad).rejects.toThrow("HTTP 400: bad item");
  });

  test("recovers from HTTP 413 Payload Too Large on a multi-item batch by splitting and delivering items individually (#12027)", async () => {
    ProbeResponseBatcher.configure({
      batchSize: 3,
      flushIntervalMs: 60_000,
      maxRetries: 0,
    });

    fetchSpy.mockImplementation(
      async (request: Parameters<typeof API.fetch>[0]) => {
        if (request.url.toString().endsWith("/probe/response/ingest-batch")) {
          return new HTTPErrorResponse(
            413,
            { message: "Payload Too Large" },
            {},
          ) as never;
        }

        const single: ProbeMonitorResponse = (
          request.data as Record<string, unknown>
        )["probeMonitorResponse"] as ProbeMonitorResponse;

        if (single.responseBody === "oversized-single") {
          return new HTTPErrorResponse(
            413,
            { message: "Payload Too Large" },
            {},
          ) as never;
        }

        return new HTTPResponse(200, {}, {}) as never;
      },
    );

    const p1: Promise<void> = ProbeResponseBatcher.enqueue({
      result: makeResponse(1, "normal-1"),
      what: "monitor 1",
    });
    const p2: Promise<void> = ProbeResponseBatcher.enqueue({
      result: makeResponse(2, "oversized-single"),
      what: "monitor 2",
    });
    const p3: Promise<void> = ProbeResponseBatcher.enqueue({
      result: makeResponse(3, "normal-3"),
      what: "monitor 3",
    });

    await expect(p1).resolves.toBeUndefined();
    await expect(p2).rejects.toThrow("HTTP 413: Payload Too Large");
    await expect(p3).resolves.toBeUndefined();

    // 1 batch attempt + 3 individual deliveries; 413 does NOT trip rolling-upgrade fallback TTL.
    expect(fetchSpy).toHaveBeenCalledTimes(4);
    expect(ProbeResponseBatcher.isBatchFallbackActive()).toBe(false);
    expect(fetchSpy.mock.calls[0]![0].url.toString()).toContain(
      "/probe/response/ingest-batch",
    );
    expect(fetchSpy.mock.calls[1]![0].url.toString()).toMatch(
      /\/probe\/response\/ingest$/,
    );
    expect(fetchSpy.mock.calls[2]![0].url.toString()).toMatch(
      /\/probe\/response\/ingest$/,
    );
    expect(fetchSpy.mock.calls[3]![0].url.toString()).toMatch(
      /\/probe\/response\/ingest$/,
    );
  });

  test("does not retry or loop when a single-item batch gets HTTP 413 (#12027)", async () => {
    ProbeResponseBatcher.configure({
      batchSize: 1,
      flushIntervalMs: 0,
      maxRetries: 2,
    });

    fetchSpy.mockResolvedValueOnce(
      new HTTPErrorResponse(413, { message: "Payload Too Large" }, {}) as never,
    );

    await expect(
      ProbeResponseBatcher.enqueue({
        result: makeResponse(1, "too-large"),
        what: "monitor 1",
      }),
    ).rejects.toThrow("HTTP 413: Payload Too Large");

    expect(fetchSpy).toHaveBeenCalledTimes(1);
    expect(sleepSpy).not.toHaveBeenCalled();
  });

  test("scrubs transport errors so probeKey and secret payloads never escape in rejections", async () => {
    ProbeResponseBatcher.configure({
      batchSize: 1,
      flushIntervalMs: 0,
      maxRetries: 1,
      baseRetryDelayMs: 10,
    });

    const rawAxiosError: Error & { config?: unknown } = new Error(
      "socket hang up",
    );
    rawAxiosError.config = {
      data: JSON.stringify({
        probeKey: "super-secret-probe-key",
        secretValue: "top-secret-token",
      }),
    };
    fetchSpy.mockRejectedValue(
      new APIException("socket hang up", rawAxiosError),
    );

    let caught: Error | null = null;
    try {
      await ProbeResponseBatcher.enqueue({
        result: makeResponse(1, "top-secret-token"),
        what: "monitor 1",
      });
    } catch (err) {
      caught = err as Error;
    }

    expect(caught).toBeInstanceOf(Error);
    expect(caught?.message).toContain("to OneUptime failed");
    expect(caught?.message).toContain("socket hang up");
    expect(caught?.message).not.toContain("super-secret-probe-key");
    expect(caught?.message).not.toContain("top-secret-token");
    expect(fetchSpy).toHaveBeenCalledTimes(2);
  });

  test("registers GracefulShutdown handler that flushes pending responses before exit", async () => {
    ProbeResponseBatcher.configure({
      batchSize: 50,
      flushIntervalMs: 60_000,
    });

    const p1: Promise<void> = ProbeResponseBatcher.enqueue({
      result: makeResponse(1),
      what: "monitor 1",
    });
    const p2: Promise<void> = ProbeResponseBatcher.enqueue({
      result: makeResponse(2),
      what: "monitor 2",
    });

    expect(shutdownSpy).toHaveBeenCalledTimes(1);
    expect(shutdownSpy).toHaveBeenCalledWith(
      "ProbeResponseBatcher",
      ShutdownPriority.Buffers,
      expect.any(Function),
    );
    expect(fetchSpy).not.toHaveBeenCalled();

    const shutdownCallback: () => Promise<void> | void =
      shutdownSpy.mock.calls[0]![2];
    await shutdownCallback();
    await Promise.all([p1, p2]);

    expect(fetchSpy).toHaveBeenCalledTimes(1);
    expect(ProbeResponseBatcher.getPendingCount()).toBe(0);
  });
});
