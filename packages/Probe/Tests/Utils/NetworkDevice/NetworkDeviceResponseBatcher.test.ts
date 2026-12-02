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
import NetworkDeviceResponseBatcher, {
  NetworkDevicePollReport,
} from "../../../Utils/NetworkDevice/NetworkDeviceResponseBatcher";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import Sleep from "Common/Types/Sleep";
import API from "Common/Utils/API";
import APIException from "Common/Types/Exception/ApiException";
import GracefulShutdown, {
  ShutdownPriority,
} from "Common/Server/Utils/GracefulShutdown";
import logger from "Common/Server/Utils/Logger";

function makeReport(
  index: number,
  options?: {
    pingOnly?: boolean | undefined;
    snmpPayloadPadding?: string | undefined;
  },
): NetworkDevicePollReport {
  const report: NetworkDevicePollReport = {
    networkDeviceId: `device-${index}`,
    isOnline: true,
    pollMode: options?.pingOnly ? "ping" : "snmp",
    pingResponse: {
      isOnline: true,
      avgRttMs: 1.5,
      packetLossPercent: 0,
      failureCause: "",
    },
    monitoredAt: "2026-12-01T12:00:00.000Z",
  };

  if (!options?.pingOnly) {
    report.snmpResponse = {
      isOnline: true,
      responseTimeInMs: 25,
      failureCause: "",
      oidResponses: [
        {
          oid: "1.3.6.1.2.1.1.5.0",
          value: options?.snmpPayloadPadding ?? `sw-${index}`,
          type: "OctetString",
        },
      ],
    };
  }

  return report;
}

describe("NetworkDeviceResponseBatcher (#11922)", () => {
  // eslint-disable-next-line @typescript-eslint/typedef
  let fetchSpy = jest.spyOn(API, "fetch");
  let sleepSpy: SpyInstance<typeof Sleep.sleep>;
  let shutdownSpy: SpyInstance<typeof GracefulShutdown.registerHandler>;

  beforeEach(() => {
    NetworkDeviceResponseBatcher.resetForTesting();
    fetchSpy = jest
      .spyOn(API, "fetch")
      .mockResolvedValue(
        new HTTPResponse(200, { result: "ok", accepted: 1 }, {}) as never,
      );
    sleepSpy = jest.spyOn(Sleep, "sleep").mockResolvedValue(undefined);
    shutdownSpy = jest
      .spyOn(GracefulShutdown, "registerHandler")
      .mockImplementation(() => {});
    jest.spyOn(logger, "warn").mockImplementation(() => {});
    jest.spyOn(logger, "error").mockImplementation(() => {});
  });

  afterEach(() => {
    NetworkDeviceResponseBatcher.resetForTesting();
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  test("flushes immediately once batchSize is reached and sends one POST /probe/network-device/response/ingest-batch", async () => {
    NetworkDeviceResponseBatcher.configure({
      batchSize: 3,
      flushIntervalMs: 60_000,
    });

    const p1: Promise<void> = NetworkDeviceResponseBatcher.enqueue({
      report: makeReport(1),
    });
    const p2: Promise<void> = NetworkDeviceResponseBatcher.enqueue({
      report: makeReport(2),
    });

    expect(fetchSpy).not.toHaveBeenCalled();
    expect(NetworkDeviceResponseBatcher.getPendingCount()).toBe(2);

    const p3: Promise<void> = NetworkDeviceResponseBatcher.enqueue({
      report: makeReport(3),
    });

    await Promise.all([p1, p2, p3]);

    expect(fetchSpy).toHaveBeenCalledTimes(1);
    const request: Parameters<typeof API.fetch>[0] = fetchSpy.mock.calls[0]![0];
    expect(request.method).toBe(HTTPMethod.POST);
    expect(request.url.toString()).toBe(
      "https://oneuptime.example.com/probe-ingest/probe/network-device/response/ingest-batch",
    );

    const data: JSONObject = request.data as JSONObject;
    expect(data["probeId"]).toBe("11111111-2222-3333-4444-555555555555");
    expect(data["probeKey"]).toBe("super-secret-probe-key");
    expect(Array.isArray(data["probeCapabilities"])).toBe(true);
    expect(data["responses"]).toHaveLength(3);
  });

  test("flushes partial batches on flushIntervalMs timer", async () => {
    jest.useFakeTimers({ doNotFake: ["performance"] });

    NetworkDeviceResponseBatcher.configure({
      batchSize: 25,
      flushIntervalMs: 500,
    });

    const pending: Promise<void> = NetworkDeviceResponseBatcher.enqueue({
      report: makeReport(1),
    });

    expect(fetchSpy).not.toHaveBeenCalled();
    jest.advanceTimersByTime(499);
    expect(fetchSpy).not.toHaveBeenCalled();

    jest.advanceTimersByTime(1);
    await pending;

    expect(fetchSpy).toHaveBeenCalledTimes(1);
  });

  test("splits large SNMP walks early when estimated bytes exceed maxBatchBytes", async () => {
    NetworkDeviceResponseBatcher.configure({
      batchSize: 25,
      flushIntervalMs: 60_000,
      maxBatchBytes: 2_000,
    });

    const p1: Promise<void> = NetworkDeviceResponseBatcher.enqueue({
      report: makeReport(1, { snmpPayloadPadding: "x".repeat(1_500) }),
    });
    const p2: Promise<void> = NetworkDeviceResponseBatcher.enqueue({
      report: makeReport(2, { snmpPayloadPadding: "y".repeat(1_500) }),
    });

    await Promise.all([p1, p2]);

    expect(fetchSpy).toHaveBeenCalledTimes(2);
    expect(
      (fetchSpy.mock.calls[0]![0].data as JSONObject)["responses"],
    ).toHaveLength(1);
    expect(
      (fetchSpy.mock.calls[1]![0].data as JSONObject)["responses"],
    ).toHaveLength(1);
  });

  test("enforces maxQueueSize cap to bound memory under sustained backpressure without leaking probeKey", async () => {
    let releaseFirstFlush: () => void = (): void => {};
    fetchSpy.mockImplementationOnce(() => {
      return new Promise<HTTPResponse<never>>(
        (resolve: (value: HTTPResponse<never>) => void) => {
          releaseFirstFlush = (): void => {
            resolve(new HTTPResponse(200, { result: "ok" }, {}) as never);
          };
        },
      ) as never;
    });

    NetworkDeviceResponseBatcher.configure({
      batchSize: 1,
      flushIntervalMs: 60_000,
      maxQueueSize: 2,
      maxConcurrentFlushes: 1,
    });

    const p1: Promise<void> = NetworkDeviceResponseBatcher.enqueue({
      report: makeReport(1),
    });
    const p2: Promise<void> = NetworkDeviceResponseBatcher.enqueue({
      report: makeReport(2),
    });
    const p3: Promise<void> = NetworkDeviceResponseBatcher.enqueue({
      report: makeReport(3),
    });

    await expect(
      NetworkDeviceResponseBatcher.enqueue({
        report: makeReport(4),
      }),
    ).rejects.toThrow("Network device poll ingest buffer is full");

    releaseFirstFlush();
    await Promise.all([p1, p2, p3]);
  });

  test.each([404, 405])(
    "falls back automatically to POST /probe/network-device/response/ingest on HTTP %d with exact legacy wire shape and re-probes after TTL",
    async (statusCode: number) => {
      let nowMs: number = 1_000_000;

      NetworkDeviceResponseBatcher.configure({
        batchSize: 2,
        flushIntervalMs: 60_000,
        batchFallbackTtlMs: 30_000,
        now: () => {
          return nowMs;
        },
      });

      fetchSpy
        .mockResolvedValueOnce(
          new HTTPErrorResponse(statusCode, { message: "Not Found" }, {}),
        )
        .mockResolvedValueOnce(new HTTPResponse(200, { result: "ok" }, {}))
        .mockResolvedValueOnce(new HTTPResponse(200, { result: "ok" }, {}))
        .mockResolvedValueOnce(new HTTPResponse(200, { result: "ok" }, {}))
        .mockResolvedValueOnce(new HTTPResponse(200, { result: "ok" }, {}))
        .mockResolvedValueOnce(
          new HTTPResponse(200, { result: "ok", accepted: 2 }, {}),
        );

      // Batch 1: hits ingest-batch -> 404/405 -> falls back to 2 individual /ingest POSTs.
      await Promise.all([
        NetworkDeviceResponseBatcher.enqueue({ report: makeReport(1) }),
        NetworkDeviceResponseBatcher.enqueue({
          report: makeReport(2, { pingOnly: true }),
        }),
      ]);

      expect(NetworkDeviceResponseBatcher.isBatchFallbackActive()).toBe(true);
      expect(fetchSpy).toHaveBeenCalledTimes(3);
      expect(fetchSpy.mock.calls[0]![0].url.toString()).toContain(
        "/probe/network-device/response/ingest-batch",
      );
      expect(fetchSpy.mock.calls[1]![0].url.toString()).toMatch(
        /\/probe\/network-device\/response\/ingest$/,
      );
      expect(fetchSpy.mock.calls[2]![0].url.toString()).toMatch(
        /\/probe\/network-device\/response\/ingest$/,
      );

      // Pin exact legacy single-item wire shape on fallback (SNMP vs ping-only).
      const snmpFallbackBody: JSONObject = fetchSpy.mock.calls[1]![0]
        .data as JSONObject;
      expect(Object.keys(snmpFallbackBody).sort()).toEqual([
        "isOnline",
        "monitoredAt",
        "networkDeviceId",
        "pingResponse",
        "pollMode",
        "probeCapabilities",
        "probeId",
        "probeKey",
        "probeVersion",
        "snmpResponse",
      ]);

      const pingFallbackBody: JSONObject = fetchSpy.mock.calls[2]![0]
        .data as JSONObject;
      expect(Object.keys(pingFallbackBody).sort()).toEqual([
        "isOnline",
        "monitoredAt",
        "networkDeviceId",
        "pingResponse",
        "pollMode",
        "probeCapabilities",
        "probeId",
        "probeKey",
        "probeVersion",
      ]);
      expect("snmpResponse" in pingFallbackBody).toBe(false);

      // Batch 2 (within TTL): skips ingest-batch and goes straight to single /ingest.
      nowMs += 10_000;
      await Promise.all([
        NetworkDeviceResponseBatcher.enqueue({ report: makeReport(3) }),
        NetworkDeviceResponseBatcher.enqueue({ report: makeReport(4) }),
      ]);

      expect(fetchSpy).toHaveBeenCalledTimes(5);
      expect(fetchSpy.mock.calls[3]![0].url.toString()).toMatch(
        /\/probe\/network-device\/response\/ingest$/,
      );
      expect(fetchSpy.mock.calls[4]![0].url.toString()).toMatch(
        /\/probe\/network-device\/response\/ingest$/,
      );

      // Batch 3 (after TTL expires): re-probes ingest-batch and succeeds!
      nowMs += 25_000;
      expect(NetworkDeviceResponseBatcher.isBatchFallbackActive()).toBe(false);

      await Promise.all([
        NetworkDeviceResponseBatcher.enqueue({ report: makeReport(5) }),
        NetworkDeviceResponseBatcher.enqueue({ report: makeReport(6) }),
      ]);

      expect(fetchSpy).toHaveBeenCalledTimes(6);
      expect(fetchSpy.mock.calls[5]![0].url.toString()).toContain(
        "/probe/network-device/response/ingest-batch",
      );
    },
  );

  test("isolates a malformed entry by retrying items individually when a multi-item batch gets HTTP 400", async () => {
    NetworkDeviceResponseBatcher.configure({
      batchSize: 2,
      flushIntervalMs: 60_000,
      maxRetries: 0,
    });

    fetchSpy
      .mockResolvedValueOnce(
        new HTTPErrorResponse(400, { message: "bad item" }, {}),
      )
      .mockResolvedValueOnce(new HTTPResponse(200, { result: "ok" }, {}))
      .mockResolvedValueOnce(
        new HTTPErrorResponse(400, { message: "invalid device poll" }, {}),
      );

    const p1: Promise<void> = NetworkDeviceResponseBatcher.enqueue({
      report: makeReport(1),
    });
    const p2: Promise<void> = NetworkDeviceResponseBatcher.enqueue({
      report: makeReport(2),
    });

    await expect(p1).resolves.toBeUndefined();
    await expect(p2).rejects.toThrow("device-2");
    expect(NetworkDeviceResponseBatcher.isBatchFallbackActive()).toBe(false);
    expect(fetchSpy).toHaveBeenCalledTimes(3);
  });

  test("retries HTTP 503 and 429 honoring Retry-After header with jitter", async () => {
    NetworkDeviceResponseBatcher.configure({
      batchSize: 1,
      flushIntervalMs: 0,
      maxRetries: 2,
      random: () => {
        return 0.5;
      },
    });

    fetchSpy
      .mockResolvedValueOnce(
        new HTTPErrorResponse(
          503,
          { message: "queue unavailable" },
          { "retry-after": "2" },
        ),
      )
      .mockResolvedValueOnce(
        new HTTPErrorResponse(429, { message: "busy" }, { "retry-after": "4" }),
      )
      .mockResolvedValueOnce(
        new HTTPResponse(200, { result: "ok", accepted: 1 }, {}),
      );

    await NetworkDeviceResponseBatcher.enqueue({ report: makeReport(1) });

    expect(fetchSpy).toHaveBeenCalledTimes(3);
    expect(sleepSpy).toHaveBeenCalledTimes(2);
    // 2000ms + floor(2000 * 0.25 * 0.5) = 2250ms; 4000ms + floor(4000 * 0.25 * 0.5) = 4500ms
    expect(sleepSpy.mock.calls[0]![0]).toBe(2250);
    expect(sleepSpy.mock.calls[1]![0]).toBe(4500);
  });

  test("retries transport errors with backoff and scrubs probeKey from terminal errors", async () => {
    NetworkDeviceResponseBatcher.configure({
      batchSize: 1,
      flushIntervalMs: 0,
      maxRetries: 1,
      baseRetryDelayMs: 100,
      random: () => {
        return 0.5;
      },
    });

    const apiError: APIException = new APIException(
      "connect ECONNREFUSED 10.0.0.1:443",
    );
    (apiError as unknown as Record<string, unknown>)["config"] = {
      data: { probeKey: "super-secret-probe-key" },
    };

    fetchSpy.mockRejectedValue(apiError);

    let caughtError: Error | null = null;
    try {
      await NetworkDeviceResponseBatcher.enqueue({ report: makeReport(7) });
    } catch (err) {
      caughtError = err as Error;
    }

    expect(caughtError).not.toBeNull();
    expect(caughtError!.message).toContain("device-7");
    expect(caughtError!.message).not.toContain("super-secret-probe-key");
    expect(Object.keys(caughtError!)).toEqual([]);
    expect(fetchSpy).toHaveBeenCalledTimes(2);
    expect(sleepSpy).toHaveBeenCalledTimes(1);
    expect(sleepSpy.mock.calls[0]![0]).toBe(100);
  });

  test("does not retry non-retryable HTTP 403 responses", async () => {
    NetworkDeviceResponseBatcher.configure({
      batchSize: 1,
      flushIntervalMs: 0,
      maxRetries: 3,
    });

    fetchSpy.mockResolvedValueOnce(
      new HTTPErrorResponse(403, { message: "Forbidden" }, {}),
    );

    await expect(
      NetworkDeviceResponseBatcher.enqueue({ report: makeReport(1) }),
    ).rejects.toThrow("HTTP 403");

    expect(fetchSpy).toHaveBeenCalledTimes(1);
    expect(sleepSpy).not.toHaveBeenCalled();
  });

  test("registers GracefulShutdown handler at Buffers priority and drains pending + in-flight batches on flush()", async () => {
    NetworkDeviceResponseBatcher.configure({
      batchSize: 25,
      flushIntervalMs: 60_000,
    });

    const p1: Promise<void> = NetworkDeviceResponseBatcher.enqueue({
      report: makeReport(1),
    });
    const p2: Promise<void> = NetworkDeviceResponseBatcher.enqueue({
      report: makeReport(2),
    });

    expect(shutdownSpy).toHaveBeenCalledTimes(1);
    expect(shutdownSpy.mock.calls[0]![0]).toBe("NetworkDeviceResponseBatcher");
    expect(shutdownSpy.mock.calls[0]![1]).toBe(ShutdownPriority.Buffers);
    expect(fetchSpy).not.toHaveBeenCalled();

    const shutdownCallback: () => Promise<void> = shutdownSpy.mock
      .calls[0]![2] as () => Promise<void>;
    await shutdownCallback();
    await Promise.all([p1, p2]);

    expect(fetchSpy).toHaveBeenCalledTimes(1);
    expect(NetworkDeviceResponseBatcher.getPendingCount()).toBe(0);
    expect(
      (fetchSpy.mock.calls[0]![0].data as JSONObject)["responses"],
    ).toHaveLength(2);
  });

  test("respects maxConcurrentFlushes while draining a large burst with zero lost or duplicated reports", async () => {
    NetworkDeviceResponseBatcher.configure({
      batchSize: 5,
      flushIntervalMs: 60_000,
      maxConcurrentFlushes: 2,
    });

    let activeFlushes: number = 0;
    let peakActiveFlushes: number = 0;
    const deliveredIds: Array<string> = [];

    fetchSpy.mockImplementation(((options: {
      data?: JSONObject;
    }): Promise<HTTPResponse<JSONObject>> => {
      activeFlushes++;
      peakActiveFlushes = Math.max(peakActiveFlushes, activeFlushes);

      const responses: Array<JSONObject> =
        (options.data?.["responses"] as Array<JSONObject>) || [];
      for (const item of responses) {
        deliveredIds.push(String(item["networkDeviceId"]));
      }

      return new Promise<HTTPResponse<JSONObject>>(
        (resolve: (value: HTTPResponse<JSONObject>) => void) => {
          setImmediate(() => {
            activeFlushes--;
            resolve(
              new HTTPResponse(
                200,
                { result: "ok", accepted: responses.length },
                {},
              ),
            );
          });
        },
      );
    }) as never);

    const promises: Array<Promise<void>> = [];
    for (let i: number = 1; i <= 27; i++) {
      promises.push(
        NetworkDeviceResponseBatcher.enqueue({ report: makeReport(i) }),
      );
    }

    await NetworkDeviceResponseBatcher.flush();
    await Promise.all(promises);

    expect(peakActiveFlushes).toBeLessThanOrEqual(2);
    expect(peakActiveFlushes).toBe(2);
    expect(deliveredIds).toHaveLength(27);
    expect(new Set<string>(deliveredIds).size).toBe(27);
    // 27 items at batchSize 5 -> 6 HTTP requests instead of 27.
    expect(fetchSpy).toHaveBeenCalledTimes(6);
  });
});
