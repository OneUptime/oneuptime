// Set required env vars before importing modules that pull in Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";
process.env["PROBE_MONITORING_WORKERS"] = "2";
process.env["PROBE_MONITOR_FETCH_LIMIT"] = "10";
process.env["PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY"] = "2";
process.env["PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE"] = "3";
process.env["PROBE_MONITOR_CHECK_TIMEOUT_IN_MS"] = "5000";

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { JSONObject } from "Common/Types/JSON";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorType from "Common/Types/Monitor/MonitorType";
import Sleep from "Common/Types/Sleep";
import API from "Common/Utils/API";
import logger from "Common/Server/Utils/Logger";
import Telemetry from "Common/Server/Utils/Telemetry";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import MonitorUtil from "../../../Utils/Monitors/Monitor";
import ServerBusy from "../../../Utils/ServerBusy";
import {
  FetchListAndProbe,
  getSyntheticCheckSlots,
  getSyntheticRejectedCount,
  getSyntheticWaiterCount,
  resetProbeWorkerRunState,
  whenMonitorChecksSettle,
} from "../../../Jobs/Monitor/FetchList";

interface DeferredCheck {
  monitorId: string;
  finish: () => void;
}

interface MetricRecord {
  value: number;
  attributes?: Record<string, unknown> | undefined;
}

async function flushEventLoop(): Promise<void> {
  for (let i: number = 0; i < 6; i++) {
    await new Promise<void>((resolve: () => void) => {
      setImmediate(resolve);
    });
  }
}

describe("FetchList synthetic monitor backpressure (#12027)", () => {
  let heldChecks: Array<DeferredCheck>;
  let runningSynthetics: number;
  let peakRunningSynthetics: number;
  let rejectedCounterCalls: Array<MetricRecord>;
  let gaugeCallback: (() => { running: number; waiting: number }) | null;
  let fetchCalls: number;
  let remainingServerMonitors: Array<JSONObject>;

  beforeEach(() => {
    resetProbeWorkerRunState();
    ServerBusy.reset();
    heldChecks = [];
    runningSynthetics = 0;
    peakRunningSynthetics = 0;
    rejectedCounterCalls = [];
    gaugeCallback = null;
    fetchCalls = 0;
    remainingServerMonitors = [];

    jest.spyOn(Sleep, "sleep").mockResolvedValue(undefined);
    jest.spyOn(logger, "warn").mockImplementation(() => {});
    jest.spyOn(logger, "error").mockImplementation(() => {});
    jest.spyOn(logger, "debug").mockImplementation(() => {});
    jest.spyOn(logger, "info").mockImplementation(() => {});

    jest.spyOn(Telemetry, "isMetricsEnabled").mockReturnValue(true);
    jest.spyOn(AppMetrics, "getProbeSyntheticRejectedCounter").mockReturnValue({
      add: (value: number, attributes?: Record<string, unknown>): void => {
        rejectedCounterCalls.push({ value, attributes });
      },
    } as unknown as ReturnType<
      typeof AppMetrics.getProbeSyntheticRejectedCounter
    >);
    jest
      .spyOn(AppMetrics, "registerProbeSyntheticSlotGauges")
      .mockImplementation(
        (getState: () => { running: number; waiting: number }): void => {
          gaugeCallback = getState;
        },
      );

    jest.spyOn(API, "fetch").mockImplementation((async (options: {
      data?: JSONObject;
    }): Promise<unknown> => {
      fetchCalls++;
      const limit: number = Number(options.data?.["limit"] || 10);
      const batch: Array<JSONObject> = remainingServerMonitors.splice(0, limit);
      return { data: batch };
    }) as never);

    jest
      .spyOn(MonitorUtil, "probeMonitor")
      .mockImplementation(async (monitor: Monitor): Promise<void> => {
        if (monitor.monitorType === MonitorType.SyntheticMonitor) {
          runningSynthetics++;
          peakRunningSynthetics = Math.max(
            peakRunningSynthetics,
            runningSynthetics,
          );
          try {
            await new Promise<void>((resolve: () => void) => {
              heldChecks.push({
                monitorId: monitor.id!.toString(),
                finish: resolve,
              });
            });
          } finally {
            runningSynthetics--;
          }
        }
      });
  });

  afterEach(async () => {
    remainingServerMonitors = [];
    while (heldChecks.length > 0) {
      const next: DeferredCheck | undefined = heldChecks.shift();
      next?.finish();
      await flushEventLoop();
    }
    await whenMonitorChecksSettle();
    resetProbeWorkerRunState();
    jest.restoreAllMocks();
  });

  function enqueueSyntheticMonitors(count: number, offset: number = 0): void {
    for (let i: number = 0; i < count; i++) {
      remainingServerMonitors.push({
        _id: `00000000-0000-4000-8000-${String(offset + i).padStart(12, "0")}`,
        monitorType: MonitorType.SyntheticMonitor,
        projectId: "99999999-0000-4000-8000-000000000000",
      });
    }
  }

  test("caps synthetic waiters at PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE, stops claiming when saturated, and resumes once waiters drain", async () => {
    // 20 synthetic monitors due on server; probe has concurrency=2, maxQueueSize=3, fetchLimit=10.
    enqueueSyntheticMonitors(20);

    const worker1: FetchListAndProbe = new FetchListAndProbe("Worker 1", 1);
    await worker1.run();
    await flushEventLoop();

    /*
     * First batch claimed 10 synthetic monitors:
     * - 2 started immediately (concurrency = 2)
     * - 3 queued in waiters (maxQueueSize = 3)
     * - 5 rejected via waiter_queue_full backpressure
     * Then the next loop iteration saw synthetic lane saturated and returned
     * immediately via claim_backpressure without making a second /monitor/list call!
     */
    expect(fetchCalls).toBe(1);
    expect(remainingServerMonitors).toHaveLength(10);
    expect(peakRunningSynthetics).toBe(2);
    expect(getSyntheticCheckSlots().getInUse()).toBe(2);
    expect(getSyntheticWaiterCount()).toBe(3);
    expect(getSyntheticRejectedCount()).toBe(6); // 5 waiter_queue_full + 1 claim_backpressure

    expect(
      rejectedCounterCalls.filter((call: MetricRecord) => {
        return call.attributes?.["reason"] === "waiter_queue_full";
      }),
    ).toHaveLength(5);
    expect(
      rejectedCounterCalls.filter((call: MetricRecord) => {
        return call.attributes?.["reason"] === "claim_backpressure";
      }),
    ).toHaveLength(1);

    if (gaugeCallback) {
      expect(gaugeCallback()).toEqual({ running: 2, waiting: 3 });
    }

    // A second worker tick while still saturated does NOT hit /monitor/list at all.
    const worker2: FetchListAndProbe = new FetchListAndProbe("Worker 2", 2);
    await worker2.run();
    expect(fetchCalls).toBe(1);
    expect(remainingServerMonitors).toHaveLength(10);
    expect(getSyntheticRejectedCount()).toBe(7); // +1 claim_backpressure

    // Drain 1 running check -> 1 waiter advances into running (2 running, 2 waiting < 3 max).
    heldChecks.shift()!.finish();
    await flushEventLoop();

    expect(getSyntheticCheckSlots().getInUse()).toBe(2);
    expect(getSyntheticWaiterCount()).toBe(2);

    // Now the lane has waiter headroom again, so claiming resumes!
    const worker3: FetchListAndProbe = new FetchListAndProbe("Worker 1", 1);
    await worker3.run();
    await flushEventLoop();

    expect(fetchCalls).toBe(2);
    expect(remainingServerMonitors).toHaveLength(0);
    expect(getSyntheticWaiterCount()).toBeLessThanOrEqual(3);
    expect(peakRunningSynthetics).toBe(2);
  });
});
