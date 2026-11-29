import MonitorMetricUtil, {
  MONITOR_METRIC_FLUSH_BATCH_SIZE,
  MONITOR_METRIC_FLUSH_INTERVAL_MS,
  MONITOR_METRIC_MAX_BUFFER_SIZE,
  MonitorMetricBuffer,
} from "../../../../Server/Utils/Monitor/MonitorMetricUtil";
import MetricService from "../../../../Server/Services/MetricService";
import GracefulShutdown, {
  ShutdownPriority,
} from "../../../../Server/Utils/GracefulShutdown";
import logger from "../../../../Server/Utils/Logger";
import DataToProcess from "../../../../Types/Monitor/DataToProcess";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../Types/ObjectID";
import { JSONObject } from "../../../../Types/JSON";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

function makeMetricRow(index: number): JSONObject {
  return {
    projectId: "11111111-2222-3333-4444-555555555555",
    serviceType: "Monitor",
    name: `oneuptime.monitor.response-time`,
    value: index,
    attributes: { monitorId: `mon-${index}` },
  };
}

describe("MonitorMetricBuffer", () => {
  let insertSpy: SpyInstance<typeof MetricService.insertJsonRows>;
  let shutdownSpy: SpyInstance<typeof GracefulShutdown.registerHandler>;
  let errorSpy: SpyInstance<typeof logger.error>;

  beforeEach(() => {
    insertSpy = jest
      .spyOn(MetricService, "insertJsonRows")
      .mockResolvedValue(undefined);
    shutdownSpy = jest
      .spyOn(GracefulShutdown, "registerHandler")
      .mockImplementation(() => {});
    errorSpy = jest.spyOn(logger, "error").mockImplementation(() => {});
  });

  afterEach(() => {
    MonitorMetricUtil.resetMetricBuffer();
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  test("defaults match MonitorLogUtil batching cadence", () => {
    expect(MONITOR_METRIC_FLUSH_BATCH_SIZE).toBe(5_000);
    expect(MONITOR_METRIC_FLUSH_INTERVAL_MS).toBe(2_000);
    expect(MONITOR_METRIC_MAX_BUFFER_SIZE).toBe(50_000);
  });

  test("buffers rows until flushBatchSize is reached and then flushes in one ClickHouse batch", async () => {
    const buffer: MonitorMetricBuffer = new MonitorMetricBuffer({
      enabled: true,
      flushBatchSize: 3,
      flushIntervalMs: 60_000,
      maxBufferSize: 100,
    });

    await buffer.addRows([makeMetricRow(1), makeMetricRow(2)]);
    expect(insertSpy).not.toHaveBeenCalled();
    expect(buffer.getPendingCount()).toBe(2);

    await buffer.addRows([makeMetricRow(3)]);
    await buffer.flush();
    expect(insertSpy).toHaveBeenCalledTimes(1);
    expect(insertSpy.mock.calls[0]![0]).toHaveLength(3);
    expect(buffer.getPendingCount()).toBe(0);

    buffer.reset();
  });

  test("flushes buffered rows automatically on the flush interval timer", async () => {
    jest.useFakeTimers();

    const buffer: MonitorMetricBuffer = new MonitorMetricBuffer({
      enabled: true,
      flushBatchSize: 100,
      flushIntervalMs: 2_000,
      maxBufferSize: 1_000,
    });

    await buffer.addRows([makeMetricRow(1), makeMetricRow(2)]);
    expect(insertSpy).not.toHaveBeenCalled();

    jest.advanceTimersByTime(1_999);
    await Promise.resolve();
    expect(insertSpy).not.toHaveBeenCalled();

    jest.advanceTimersByTime(1);
    await Promise.resolve();
    await Promise.resolve();

    expect(insertSpy).toHaveBeenCalledTimes(1);
    expect(insertSpy.mock.calls[0]![0]).toHaveLength(2);
    expect(buffer.getPendingCount()).toBe(0);

    buffer.reset();
  });

  test("applies backpressure and flushes in chunks when buffer would exceed maxBufferSize", async () => {
    const buffer: MonitorMetricBuffer = new MonitorMetricBuffer({
      enabled: true,
      flushBatchSize: 2,
      flushIntervalMs: 60_000,
      maxBufferSize: 3,
    });

    await buffer.addRows([makeMetricRow(1)]);
    expect(insertSpy).not.toHaveBeenCalled();

    // Adding 3 rows exceeds maxBufferSize (1 + 3 > 3), forcing an immediate flush before buffering.
    await buffer.addRows([
      makeMetricRow(2),
      makeMetricRow(3),
      makeMetricRow(4),
    ]);
    await buffer.flush();

    expect(insertSpy).toHaveBeenCalledTimes(3);
    expect(insertSpy.mock.calls[0]![0]).toHaveLength(1);
    expect(insertSpy.mock.calls[1]![0]).toHaveLength(2);
    expect(insertSpy.mock.calls[2]![0]).toHaveLength(1);
    expect(buffer.getPendingCount()).toBe(0);

    buffer.reset();
  });

  test("registers a GracefulShutdown Buffers handler that drains pending metrics on shutdown", async () => {
    const buffer: MonitorMetricBuffer = new MonitorMetricBuffer({
      enabled: true,
      flushBatchSize: 100,
      flushIntervalMs: 60_000,
      maxBufferSize: 1_000,
    });

    await buffer.addRows([makeMetricRow(1), makeMetricRow(2)]);
    expect(shutdownSpy).toHaveBeenCalledTimes(1);
    expect(shutdownSpy).toHaveBeenCalledWith(
      "MonitorMetricUtil",
      ShutdownPriority.Buffers,
      expect.any(Function),
    );
    expect(insertSpy).not.toHaveBeenCalled();

    const shutdownCallback: () => Promise<void> | void =
      shutdownSpy.mock.calls[0]![2];
    await shutdownCallback();

    expect(insertSpy).toHaveBeenCalledTimes(1);
    expect(insertSpy.mock.calls[0]![0]).toHaveLength(2);
    expect(buffer.getPendingCount()).toBe(0);

    buffer.reset();
  });

  test("logs ClickHouse insert errors without leaving an unhandled rejection", async () => {
    insertSpy.mockRejectedValueOnce(new Error("ClickHouse unavailable"));

    const buffer: MonitorMetricBuffer = new MonitorMetricBuffer({
      enabled: true,
      flushBatchSize: 1,
      flushIntervalMs: 60_000,
      maxBufferSize: 10,
    });

    await expect(buffer.addRows([makeMetricRow(1)])).resolves.toBeUndefined();
    await buffer.flush();
    expect(errorSpy).toHaveBeenCalled();
    expect(buffer.getPendingCount()).toBe(0);

    buffer.reset();
  });
});

describe("MonitorMetricUtil buffered ClickHouse writes", () => {
  let insertSpy: SpyInstance<typeof MetricService.insertJsonRows>;

  beforeEach(() => {
    insertSpy = jest
      .spyOn(MetricService, "insertJsonRows")
      .mockResolvedValue(undefined);
    jest
      .spyOn(GracefulShutdown, "registerHandler")
      .mockImplementation(() => {});
    MonitorMetricUtil.configureMetricBuffer({
      enabled: true,
      flushBatchSize: 100,
      flushIntervalMs: 60_000,
      maxBufferSize: 1_000,
    });
  });

  afterEach(() => {
    MonitorMetricUtil.resetMetricBuffer();
    jest.restoreAllMocks();
  });

  test("saveMonitorMetrics buffers rows across multiple monitors and flushes them in one insertJsonRows call", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const monitorId1: ObjectID = ObjectID.generate();
    const monitorId2: ObjectID = ObjectID.generate();
    const probeId: ObjectID = ObjectID.generate();

    const makeProbeData: (monitorId: ObjectID) => DataToProcess = (
      monitorId: ObjectID,
    ): DataToProcess => {
      return {
        monitorId,
        projectId,
        monitorStepId: ObjectID.generate(),
        probeId,
        monitoredAt: new Date("2026-11-29T12:00:00Z"),
        isOnline: true,
        responseTimeInMs: 42,
        responseCode: 200,
      } as DataToProcess;
    };

    await MonitorMetricUtil.saveMonitorMetrics({
      monitorId: monitorId1,
      projectId,
      monitorType: MonitorType.API,
      dataToProcess: makeProbeData(monitorId1),
      probeId,
    });
    await MonitorMetricUtil.saveMonitorMetrics({
      monitorId: monitorId2,
      projectId,
      monitorType: MonitorType.API,
      dataToProcess: makeProbeData(monitorId2),
      probeId,
    });

    // Neither check blocked on ClickHouse while buffered.
    expect(insertSpy).not.toHaveBeenCalled();
    expect(MonitorMetricUtil.getPendingMetricRowCount()).toBeGreaterThanOrEqual(
      4,
    );

    await MonitorMetricUtil.flushMetricBuffer();

    expect(insertSpy).toHaveBeenCalledTimes(1);
    expect(insertSpy.mock.calls[0]![0].length).toBeGreaterThanOrEqual(4);
    expect(MonitorMetricUtil.getPendingMetricRowCount()).toBe(0);
  });

  test("saveMonitorMetrics bypasses the buffer when waitUntilReadable is true", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const monitorId: ObjectID = ObjectID.generate();
    const probeId: ObjectID = ObjectID.generate();

    await MonitorMetricUtil.saveMonitorMetrics({
      monitorId,
      projectId,
      monitorType: MonitorType.API,
      dataToProcess: {
        monitorId,
        projectId,
        monitorStepId: ObjectID.generate(),
        probeId,
        monitoredAt: new Date("2026-11-29T12:00:00Z"),
        isOnline: true,
        responseTimeInMs: 55,
      } as DataToProcess,
      probeId,
      waitUntilReadable: true,
    });

    expect(insertSpy).toHaveBeenCalledTimes(1);
    expect(insertSpy.mock.calls[0]![1]).toEqual({
      clickhouseSettings: { wait_for_async_insert: 1 },
    });
    expect(MonitorMetricUtil.getPendingMetricRowCount()).toBe(0);
  });

  test("saveCriteriaFilterMatches buffers rows and flushes them in a single ClickHouse insert", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const monitorId: ObjectID = ObjectID.generate();

    await MonitorMetricUtil.saveCriteriaFilterMatches({
      monitorId,
      projectId,
      matches: [
        { filterKey: "crit-1:0", matched: true },
        { filterKey: "crit-2:0", matched: false },
      ],
      monitoredAt: new Date("2026-11-29T12:00:00Z"),
    });

    expect(insertSpy).not.toHaveBeenCalled();
    expect(MonitorMetricUtil.getPendingMetricRowCount()).toBe(2);

    await MonitorMetricUtil.flushMetricBuffer();

    expect(insertSpy).toHaveBeenCalledTimes(1);
    expect(insertSpy.mock.calls[0]![0]).toHaveLength(2);
  });
});
