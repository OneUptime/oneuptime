process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "super-secret-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";

import ProbeResponseBatcher from "../../../Utils/Monitors/ProbeResponseBatcher";
import MonitorUtil from "../../../Utils/Monitors/Monitor";
import API from "Common/Utils/API";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ProbeMonitorResponse from "Common/Types/Probe/ProbeMonitorResponse";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import MonitorType from "Common/Types/Monitor/MonitorType";
import Telemetry from "Common/Server/Utils/Telemetry";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import logger from "Common/Server/Utils/Logger";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

interface MetricRecord {
  value: number;
  attributes?: Record<string, unknown> | undefined;
}

function makeResponse(id: string): ProbeMonitorResponse {
  return {
    monitorStepId: new ObjectID(id),
    monitorId: new ObjectID(id),
    projectId: ObjectID.generate(),
    probeId: ObjectID.generate(),
    isOnline: true,
    monitoredAt: new Date(),
    failureCause: "",
  };
}

describe("Probe Self-Observability Metrics", () => {
  let batchCounterCalls: Array<MetricRecord>;
  let batchDurationCalls: Array<MetricRecord>;
  let batchSizeCalls: Array<MetricRecord>;
  let batchBytesCalls: Array<MetricRecord>;
  let droppedCalls: Array<MetricRecord>;
  let checkCounterCalls: Array<MetricRecord>;
  let checkDurationCalls: Array<MetricRecord>;

  beforeEach(() => {
    batchCounterCalls = [];
    batchDurationCalls = [];
    batchSizeCalls = [];
    batchBytesCalls = [];
    droppedCalls = [];
    checkCounterCalls = [];
    checkDurationCalls = [];

    jest.spyOn(logger, "warn").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "debug").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined;
    });

    jest.spyOn(Telemetry, "isMetricsEnabled").mockReturnValue(true);

    jest.spyOn(AppMetrics, "getProbeIngestBatchCounter").mockReturnValue({
      add: (value: number, attributes?: Record<string, unknown>): void => {
        batchCounterCalls.push({ value, attributes });
      },
    } as unknown as ReturnType<typeof AppMetrics.getProbeIngestBatchCounter>);

    jest.spyOn(AppMetrics, "getProbeIngestBatchDuration").mockReturnValue({
      record: (value: number, attributes?: Record<string, unknown>): void => {
        batchDurationCalls.push({ value, attributes });
      },
    } as unknown as ReturnType<typeof AppMetrics.getProbeIngestBatchDuration>);

    jest.spyOn(AppMetrics, "getProbeIngestBatchSize").mockReturnValue({
      record: (value: number, attributes?: Record<string, unknown>): void => {
        batchSizeCalls.push({ value, attributes });
      },
    } as unknown as ReturnType<typeof AppMetrics.getProbeIngestBatchSize>);

    jest.spyOn(AppMetrics, "getProbeIngestBatchBytesCounter").mockReturnValue({
      add: (value: number, attributes?: Record<string, unknown>): void => {
        batchBytesCalls.push({ value, attributes });
      },
    } as unknown as ReturnType<
      typeof AppMetrics.getProbeIngestBatchBytesCounter
    >);

    jest.spyOn(AppMetrics, "getProbeIngestDroppedCounter").mockReturnValue({
      add: (value: number, attributes?: Record<string, unknown>): void => {
        droppedCalls.push({ value, attributes });
      },
    } as unknown as ReturnType<typeof AppMetrics.getProbeIngestDroppedCounter>);

    jest.spyOn(AppMetrics, "getProbeCheckCounter").mockReturnValue({
      add: (value: number, attributes?: Record<string, unknown>): void => {
        checkCounterCalls.push({ value, attributes });
      },
    } as unknown as ReturnType<typeof AppMetrics.getProbeCheckCounter>);

    jest.spyOn(AppMetrics, "getProbeCheckDuration").mockReturnValue({
      record: (value: number, attributes?: Record<string, unknown>): void => {
        checkDurationCalls.push({ value, attributes });
      },
    } as unknown as ReturnType<typeof AppMetrics.getProbeCheckDuration>);

    ProbeResponseBatcher.resetForTesting();
    ProbeResponseBatcher.configure({
      batchSize: 2,
      flushIntervalMs: 0,
      maxQueueSize: 5,
      maxRetries: 0,
    });
  });

  afterEach(() => {
    ProbeResponseBatcher.resetForTesting();
    jest.restoreAllMocks();
  });

  test("emits probe.ingest.batch.{count,duration,size,bytes} with outcome=success on batch delivery", async () => {
    jest
      .spyOn(API, "fetch")
      .mockResolvedValue(new HTTPResponse<JSONObject>(200, {}, {}));

    await ProbeResponseBatcher.enqueue({
      result: makeResponse(ObjectID.generate().toString()),
      what: "monitor 1",
    });

    expect(batchCounterCalls).toEqual([
      { value: 1, attributes: { outcome: "success" } },
    ]);
    expect(batchDurationCalls).toHaveLength(1);
    expect(batchSizeCalls).toEqual([
      { value: 1, attributes: { outcome: "success" } },
    ]);
    expect(batchBytesCalls).toHaveLength(1);
    expect(batchBytesCalls[0]!.value).toBeGreaterThan(0);
    expect(droppedCalls).toHaveLength(0);
  });

  test("emits outcome=fallback when batch endpoint returns 404 and falls back to individual delivery", async () => {
    jest
      .spyOn(API, "fetch")
      .mockResolvedValueOnce(
        new HTTPErrorResponse(404, { error: "not found" }, {}),
      )
      .mockResolvedValueOnce(new HTTPResponse<JSONObject>(200, {}, {}));

    await ProbeResponseBatcher.enqueue({
      result: makeResponse(ObjectID.generate().toString()),
      what: "monitor 2",
    });
    await ProbeResponseBatcher.flush();

    expect(batchCounterCalls).toEqual([
      { value: 1, attributes: { outcome: "fallback" } },
    ]);
    expect(droppedCalls).toHaveLength(0);
  });

  test("emits outcome=error and probe.ingest.dropped.count{reason=delivery_failed} on terminal failure", async () => {
    jest
      .spyOn(API, "fetch")
      .mockResolvedValue(
        new HTTPErrorResponse(500, { error: "internal error" }, {}),
      );

    await expect(
      ProbeResponseBatcher.enqueue({
        result: makeResponse(ObjectID.generate().toString()),
        what: "monitor 3",
      }),
    ).rejects.toThrow();

    expect(batchCounterCalls).toEqual([
      { value: 1, attributes: { outcome: "error" } },
    ]);
    expect(droppedCalls).toEqual([
      { value: 1, attributes: { reason: "delivery_failed" } },
    ]);
  });

  test("emits probe.ingest.dropped.count{reason=queue_full} when maxQueueSize is exceeded", async () => {
    let releaseFirstFetch!: () => void;
    const holdFetch: Promise<HTTPResponse<JSONObject>> = new Promise(
      (resolve: (val: HTTPResponse<JSONObject>) => void): void => {
        releaseFirstFetch = (): void => {
          resolve(new HTTPResponse<JSONObject>(200, {}, {}));
        };
      },
    );

    jest.spyOn(API, "fetch").mockReturnValue(holdFetch);

    ProbeResponseBatcher.resetForTesting();
    ProbeResponseBatcher.configure({
      batchSize: 10,
      flushIntervalMs: 60_000,
      maxQueueSize: 1,
      maxRetries: 0,
    });

    const first: Promise<void> = ProbeResponseBatcher.enqueue({
      result: makeResponse(ObjectID.generate().toString()),
      what: "monitor a",
    });

    await expect(
      ProbeResponseBatcher.enqueue({
        result: makeResponse(ObjectID.generate().toString()),
        what: "monitor b",
      }),
    ).rejects.toThrow(/Probe ingest buffer is full/);

    expect(droppedCalls).toEqual([
      { value: 1, attributes: { reason: "queue_full" } },
    ]);

    const flushPromise: Promise<void> = ProbeResponseBatcher.flush();
    releaseFirstFetch();
    await Promise.all([first, flushPromise]);
  });

  test("MonitorUtil records outcome=no_step when monitor has no steps or step has no data", async () => {
    const emptyMonitor: Monitor = new Monitor();
    emptyMonitor.id = ObjectID.generate();
    emptyMonitor.projectId = ObjectID.generate();
    emptyMonitor.monitorType = MonitorType.Website;
    emptyMonitor.monitorSteps = new MonitorSteps();
    emptyMonitor.monitorSteps.data = {
      monitorStepsInstanceArray: [],
    };

    await MonitorUtil.probeMonitor(emptyMonitor);

    expect(checkCounterCalls).toContainEqual({
      value: 1,
      attributes: {
        "monitor.type": MonitorType.Website,
        outcome: "no_step",
      },
    });

    checkCounterCalls.length = 0;

    const emptyStep: MonitorStep = new MonitorStep();
    emptyStep.data = undefined;

    await MonitorUtil.probeMonitorStep({
      monitorStep: emptyStep,
      monitorType: MonitorType.API,
      monitorId: ObjectID.generate(),
      projectId: ObjectID.generate(),
    });

    expect(checkCounterCalls).toEqual([
      {
        value: 1,
        attributes: {
          "monitor.type": MonitorType.API,
          outcome: "no_step",
        },
      },
    ]);
    expect(checkDurationCalls).toHaveLength(1);
  });
});
