import QueueWorker from "Common/Server/Infrastructure/QueueWorker";
import { JSONObject } from "Common/Types/JSON";
import {
  getTelemetryDecodeByteBudget,
  setTelemetryDecodeByteBudgetForTesting,
} from "../../FeatureSet/Telemetry/Jobs/TelemetryIngest/ProcessTelemetry";
import OtelLogsIngestService from "../../FeatureSet/Telemetry/Services/OtelLogsIngestService";
import OtelTracesIngestService from "../../FeatureSet/Telemetry/Services/OtelTracesIngestService";
import OtelMetricsIngestService from "../../FeatureSet/Telemetry/Services/OtelMetricsIngestService";
import OtelProfilesIngestService from "../../FeatureSet/Telemetry/Services/OtelProfilesIngestService";
import { TelemetryType } from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import OtelPayloadDecoder from "../../FeatureSet/Telemetry/Utils/OtelPayloadDecoder";
import defaultDecodeByteBudget, {
  TelemetryDecodeByteBudget,
} from "../../FeatureSet/Telemetry/Utils/TelemetryDecodeByteBudget";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * Integration tests proving ProcessTelemetry enforces TelemetryDecodeByteBudget
 * around OtelPayloadDecoder.decode + ingest processing for OTLP Logs, Traces,
 * Metrics, and Profiles jobs (#11739):
 *   - Concurrent large OTLP bursts cannot exceed the pod decode byte budget.
 *   - Small decoded payloads shrink their lease immediately after decode so
 *     concurrency is preserved for normal small batches.
 *   - Errors during decode or ingest always release the byte budget in finally.
 */

jest.mock("Common/Server/Infrastructure/QueueWorker", () => {
  return {
    __esModule: true,
    default: {
      getWorker: jest.fn(),
    },
  };
});

jest.mock("../../FeatureSet/Telemetry/Services/OtelLogsIngestService", () => {
  return {
    __esModule: true,
    default: { processLogsFromQueue: jest.fn() },
  };
});

jest.mock("../../FeatureSet/Telemetry/Services/OtelTracesIngestService", () => {
  return {
    __esModule: true,
    default: { processTracesFromQueue: jest.fn() },
  };
});

jest.mock(
  "../../FeatureSet/Telemetry/Services/OtelMetricsIngestService",
  () => {
    return {
      __esModule: true,
      default: { processMetricsFromQueue: jest.fn() },
    };
  },
);

jest.mock(
  "../../FeatureSet/Telemetry/Services/OtelProfilesIngestService",
  () => {
    return {
      __esModule: true,
      default: { processProfilesFromQueue: jest.fn() },
    };
  },
);

jest.mock("../../FeatureSet/Telemetry/Utils/TelemetryBodyStore", () => {
  return {
    __esModule: true,
    default: {
      deleteBody: jest.fn(async (): Promise<void> => {}),
      readBody: jest.fn(),
      storeBody: jest.fn(),
    },
  };
});

jest.mock(
  "isolated-vm",
  () => {
    const Isolate: ReturnType<typeof jest.fn> = jest.fn();
    const Reference: ReturnType<typeof jest.fn> = jest.fn();
    const Callback: ReturnType<typeof jest.fn> = jest.fn();
    const ExternalCopy: ReturnType<typeof jest.fn> = jest
      .fn()
      .mockImplementation((value: unknown) => {
        return {
          copyInto: jest.fn(() => {
            return value;
          }),
        };
      });

    return {
      __esModule: true,
      default: { Isolate, Reference, Callback, ExternalCopy },
      Isolate,
      Reference,
      Callback,
      ExternalCopy,
    };
  },
  { virtual: true },
);

const PROJECT_ID: string = "11111111-1111-1111-1111-111111111111";

type WorkerHandler = (job: unknown) => Promise<void>;

function getCapturedHandler(): WorkerHandler {
  const getWorkerMock: jest.Mock =
    QueueWorker.getWorker as unknown as jest.Mock;
  expect(getWorkerMock).toHaveBeenCalled();
  return getWorkerMock.mock.calls[0]![1] as WorkerHandler;
}

function otelJob(data: {
  type: TelemetryType;
  id: number;
  bodyEncoding?: "gzip" | "none";
  ingestBytes?: number;
}): unknown {
  const productMap: Record<string, string> = {
    [TelemetryType.Logs]: "Logs",
    [TelemetryType.Traces]: "Traces",
    [TelemetryType.Metrics]: "Metrics",
    [TelemetryType.Profiles]: "Profiles",
  };

  return {
    id: `${data.type}-${data.id}`,
    name: "ProcessTelemetry",
    attemptsMade: 0,
    data: {
      type: data.type,
      projectId: PROJECT_ID,
      bodyKey: `telemetry:body:${data.type}-${data.id}`,
      bodyFormat: "json",
      bodyEncoding: data.bodyEncoding ?? "none",
      productType: productMap[data.type],
      requestHeaders: {},
      ...(data.ingestBytes !== undefined
        ? { ingestBytes: data.ingestBytes }
        : {}),
    },
  };
}

function waitMs(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

describe("ProcessTelemetry worker decode byte budget integration (#11739)", () => {
  const processLogsMock: jest.MockedFunction<
    typeof OtelLogsIngestService.processLogsFromQueue
  > = jest.mocked(OtelLogsIngestService.processLogsFromQueue);
  const processTracesMock: jest.MockedFunction<
    typeof OtelTracesIngestService.processTracesFromQueue
  > = jest.mocked(OtelTracesIngestService.processTracesFromQueue);
  const processMetricsMock: jest.MockedFunction<
    typeof OtelMetricsIngestService.processMetricsFromQueue
  > = jest.mocked(OtelMetricsIngestService.processMetricsFromQueue);
  const processProfilesMock: jest.MockedFunction<
    typeof OtelProfilesIngestService.processProfilesFromQueue
  > = jest.mocked(OtelProfilesIngestService.processProfilesFromQueue);

  beforeEach(() => {
    processLogsMock.mockReset().mockResolvedValue(undefined);
    processTracesMock.mockReset().mockResolvedValue(undefined);
    processMetricsMock.mockReset().mockResolvedValue(undefined);
    processProfilesMock.mockReset().mockResolvedValue(undefined);
  });

  afterEach(() => {
    setTelemetryDecodeByteBudgetForTesting(defaultDecodeByteBudget);
    jest.restoreAllMocks();
  });

  test("caps concurrent OTLP decodes under a burst of large payloads across all four OTLP signals", async () => {
    const handler: WorkerHandler = getCapturedHandler();
    const MIB: number = 1024 * 1024;
    const budget: TelemetryDecodeByteBudget = new TelemetryDecodeByteBudget(
      128 * MIB,
    );
    setTelemetryDecodeByteBudgetForTesting(budget);

    let activeDecodes: number = 0;
    let peakDecodes: number = 0;
    let peakBytes: number = 0;

    // 4 jobs each claiming 64 MiB compressed -> max 2 can decode simultaneously under 128 MiB cap.
    const bigPayload: JSONObject = {
      resourceLogs: [
        {
          scopeLogs: [
            {
              logRecords: Array.from({ length: 10 }, () => {
                return { body: { stringValue: "x".repeat(5000) } };
              }),
            },
          ],
        },
      ],
    };

    jest
      .spyOn(OtelPayloadDecoder, "decodeFromQueue")
      .mockImplementation(async (): Promise<JSONObject> => {
        activeDecodes++;
        peakDecodes = Math.max(peakDecodes, activeDecodes);
        peakBytes = Math.max(peakBytes, budget.inFlightBytes);
        await waitMs(25);
        activeDecodes--;
        return bigPayload;
      });

    await Promise.all([
      handler(
        otelJob({ type: TelemetryType.Logs, id: 1, bodyEncoding: "gzip" }),
      ),
      handler(
        otelJob({ type: TelemetryType.Traces, id: 2, bodyEncoding: "gzip" }),
      ),
      handler(
        otelJob({ type: TelemetryType.Metrics, id: 3, bodyEncoding: "gzip" }),
      ),
      handler(
        otelJob({ type: TelemetryType.Profiles, id: 4, bodyEncoding: "gzip" }),
      ),
    ]);

    expect(peakDecodes).toBe(2);
    expect(peakBytes).toBe(128 * MIB);
    expect(getTelemetryDecodeByteBudget().inFlightBytes).toBe(0);
    expect(getTelemetryDecodeByteBudget().waitingCount).toBe(0);
    expect(processLogsMock).toHaveBeenCalledTimes(1);
    expect(processTracesMock).toHaveBeenCalledTimes(1);
    expect(processMetricsMock).toHaveBeenCalledTimes(1);
    expect(processProfilesMock).toHaveBeenCalledTimes(1);
  });

  test("small decoded payloads release excess initial reservation immediately after decode", async () => {
    const handler: WorkerHandler = getCapturedHandler();
    const MIB: number = 1024 * 1024;
    // Budget (80 MiB) fits only ONE 64 MiB compressed reservation at a time (2 * 64 = 128 > 80)...
    const budget: TelemetryDecodeByteBudget = new TelemetryDecodeByteBudget(
      80 * MIB,
    );
    setTelemetryDecodeByteBudgetForTesting(budget);

    /*
     * ...yet once job 1 decodes a tiny body, job 2 should decode and enter ingest
     * concurrently while job 1 is still parked inside processLogsFromQueue!
     */
    jest
      .spyOn(OtelPayloadDecoder, "decodeFromQueue")
      .mockResolvedValue({ resourceLogs: [] });

    let inIngest: number = 0;
    let peakInIngest: number = 0;
    let bothInIngestResolve: () => void = () => {};
    const bothInIngest: Promise<void> = new Promise<void>(
      (resolve: () => void) => {
        bothInIngestResolve = resolve;
      },
    );

    processLogsMock.mockImplementation(async (): Promise<void> => {
      inIngest++;
      peakInIngest = Math.max(peakInIngest, inIngest);
      if (inIngest >= 2) {
        bothInIngestResolve();
      }
      await bothInIngest;
      inIngest--;
    });

    await Promise.all([
      handler(
        otelJob({ type: TelemetryType.Logs, id: 1, bodyEncoding: "gzip" }),
      ),
      handler(
        otelJob({ type: TelemetryType.Logs, id: 2, bodyEncoding: "gzip" }),
      ),
    ]);

    expect(peakInIngest).toBe(2);
    expect(budget.inFlightBytes).toBe(0);
  });

  test("releases decode byte budget cleanly on decode errors and ingest errors", async () => {
    const handler: WorkerHandler = getCapturedHandler();
    const MIB: number = 1024 * 1024;
    const budget: TelemetryDecodeByteBudget = new TelemetryDecodeByteBudget(
      64 * MIB,
    );
    setTelemetryDecodeByteBudgetForTesting(budget);

    // 1. Decode throws
    jest
      .spyOn(OtelPayloadDecoder, "decodeFromQueue")
      .mockRejectedValueOnce(new Error("ERR_BUFFER_TOO_LARGE"))
      .mockResolvedValue({ resourceSpans: [] });

    await expect(
      handler(
        otelJob({ type: TelemetryType.Traces, id: 1, bodyEncoding: "gzip" }),
      ),
    ).rejects.toThrow("ERR_BUFFER_TOO_LARGE");
    expect(budget.inFlightBytes).toBe(0);
    expect(budget.waitingCount).toBe(0);

    // 2. Ingest throws
    processTracesMock.mockRejectedValueOnce(new Error("ClickHouse down"));
    await expect(
      handler(
        otelJob({ type: TelemetryType.Traces, id: 2, bodyEncoding: "gzip" }),
      ),
    ).rejects.toThrow("ClickHouse down");
    expect(budget.inFlightBytes).toBe(0);
    expect(budget.waitingCount).toBe(0);

    // 3. Next job proceeds unimpeded
    processTracesMock.mockResolvedValueOnce(undefined);
    await expect(
      handler(
        otelJob({ type: TelemetryType.Traces, id: 3, bodyEncoding: "gzip" }),
      ),
    ).resolves.toBeUndefined();
    expect(budget.inFlightBytes).toBe(0);
  });
});
