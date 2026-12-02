// Set required env vars before importing modules that pull in Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import IPv4 from "Common/Types/IP/IPv4";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorType from "Common/Types/Monitor/MonitorType";
import NetworkPathTrace from "Common/Types/Monitor/NetworkMonitor/NetworkPathTrace";
import ObjectID from "Common/Types/ObjectID";
import ProbeMonitorResponse from "Common/Types/Probe/ProbeMonitorResponse";
import logger from "Common/Server/Utils/Logger";
import Telemetry from "Common/Server/Utils/Telemetry";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import MonitorUtil from "../../../Utils/Monitors/Monitor";
import NetworkPathMonitor from "../../../Utils/Monitors/MonitorTypes/NetworkPathMonitor";
import PingMonitor from "../../../Utils/Monitors/MonitorTypes/PingMonitor";

interface DeferredTrace {
  resolve: (value: NetworkPathTrace) => void;
  reject: (err: Error) => void;
}

function makePingStep(ip: string): MonitorStep {
  const step: MonitorStep = new MonitorStep();
  step.id = ObjectID.generate();
  step.data = {
    ...(step.data as NonNullable<MonitorStep["data"]>),
    monitorDestination: new IPv4(ip),
    retryCount: 0,
  };
  return step;
}

function makeTrace(ip: string): NetworkPathTrace {
  return {
    timestamp: new Date("2026-12-01T12:00:00Z"),
    traceRoute: {
      hops: [],
      destinationAddress: ip,
      destinationHostName: undefined,
      isComplete: true,
      totalHops: 1,
      failedHop: undefined,
      failureMessage: undefined,
    },
  };
}

async function flushMicrotasks(): Promise<void> {
  for (let i: number = 0; i < 4; i++) {
    await new Promise<void>((resolve: () => void) => {
      setImmediate(resolve);
    });
  }
}

describe("MonitorUtil bounded concurrent traceroutes (#12027)", () => {
  let skippedCounterAdds: Array<number>;
  let warnSpy: ReturnType<typeof jest.spyOn>;
  let debugSpy: ReturnType<typeof jest.spyOn>;

  beforeEach(() => {
    MonitorUtil.resetTracerouteConcurrencyForTesting();
    skippedCounterAdds = [];

    warnSpy = jest.spyOn(logger, "warn").mockImplementation(() => {});
    debugSpy = jest.spyOn(logger, "debug").mockImplementation(() => {});
    jest.spyOn(logger, "error").mockImplementation(() => {});

    jest.spyOn(Telemetry, "isMetricsEnabled").mockReturnValue(true);
    jest.spyOn(AppMetrics, "getProbeTracerouteSkippedCounter").mockReturnValue({
      add: (value: number): void => {
        skippedCounterAdds.push(value);
      },
    } as unknown as ReturnType<
      typeof AppMetrics.getProbeTracerouteSkippedCounter
    >);
    jest.spyOn(AppMetrics, "getProbeCheckCounter").mockReturnValue({
      add: (): void => {},
    } as unknown as ReturnType<typeof AppMetrics.getProbeCheckCounter>);
    jest.spyOn(AppMetrics, "getProbeCheckDuration").mockReturnValue({
      record: (): void => {},
    } as unknown as ReturnType<typeof AppMetrics.getProbeCheckDuration>);

    jest.spyOn(PingMonitor, "ping").mockResolvedValue({
      isOnline: false,
      isTimeout: false,
      failureCause: "No ICMP echo reply",
      probeAttempts: [],
      totalAttempts: 1,
    });
  });

  afterEach(() => {
    MonitorUtil.resetTracerouteConcurrencyForTesting();
    jest.restoreAllMocks();
  });

  test("defaults to max 8 concurrent traceroutes", () => {
    expect(MonitorUtil.getMaxConcurrentTraceroutes()).toBe(8);
    expect(MonitorUtil.getActiveTracerouteCount()).toBe(0);
    expect(MonitorUtil.getSkippedTracerouteCount()).toBe(0);
  });

  test("caps concurrent NetworkPathMonitor.trace calls, skips excess with clear note/metric, and releases slots even when trace throws", async () => {
    MonitorUtil.setMaxConcurrentTraceroutesForTesting(2);

    const pendingTraces: Array<DeferredTrace> = [];
    let activeTraceCalls: number = 0;
    let peakActiveTraceCalls: number = 0;

    const traceSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(NetworkPathMonitor, "trace")
      .mockImplementation(() => {
        activeTraceCalls++;
        peakActiveTraceCalls = Math.max(peakActiveTraceCalls, activeTraceCalls);
        return new Promise<NetworkPathTrace>(
          (
            resolve: (value: NetworkPathTrace) => void,
            reject: (err: Error) => void,
          ) => {
            pendingTraces.push({
              resolve: (val: NetworkPathTrace): void => {
                activeTraceCalls--;
                resolve(val);
              },
              reject: (err: Error): void => {
                activeTraceCalls--;
                reject(err);
              },
            });
          },
        );
      });

    // Launch 5 failing Ping checks concurrently during a simulated egress outage.
    const checkPromises: Array<Promise<ProbeMonitorResponse | null>> = [
      "10.0.0.1",
      "10.0.0.2",
      "10.0.0.3",
      "10.0.0.4",
      "10.0.0.5",
    ].map((ip: string) => {
      return MonitorUtil.probeMonitorStep({
        monitorStep: makePingStep(ip),
        monitorType: MonitorType.Ping,
        monitorId: ObjectID.generate(),
        projectId: ObjectID.generate(),
      });
    });

    await flushMicrotasks();

    // Only 2 traceroutes entered flight; the other 3 skipped immediately without blocking.
    expect(traceSpy).toHaveBeenCalledTimes(2);
    expect(peakActiveTraceCalls).toBe(2);
    expect(MonitorUtil.getActiveTracerouteCount()).toBe(2);
    expect(MonitorUtil.getSkippedTracerouteCount()).toBe(3);
    expect(skippedCounterAdds).toEqual([1, 1, 1]);

    // Rate-limited warning: 1 warn + 2 debug messages.
    expect(warnSpy).toHaveBeenCalledTimes(1);
    expect(String(warnSpy.mock.calls[0]![0])).toContain(
      "Skipping network path traceroute",
    );
    expect(
      debugSpy.mock.calls.filter((call: Array<unknown>) => {
        return String(call[0]).includes("Skipped network path traceroute");
      }),
    ).toHaveLength(2);

    // Resolve check 1's trace normally and reject check 2's trace to verify finally cleanup.
    pendingTraces[0]!.resolve(makeTrace("10.0.0.1"));
    pendingTraces[1]!.reject(new Error("traceroute exited with code 1"));

    const results: Array<ProbeMonitorResponse | null> =
      await Promise.all(checkPromises);

    expect(MonitorUtil.getActiveTracerouteCount()).toBe(0);

    // Check 1 got its trace result.
    expect(results[0]?.networkPathTrace?.traceRoute?.isComplete).toBe(true);
    // Check 2 caught the trace error without failing the monitor check itself.
    expect(results[1]?.isOnline).toBe(false);
    expect(results[1]?.networkPathTrace).toBeUndefined();
    // Checks 3..5 got a clear skipped note.
    for (const idx of [2, 3, 4]) {
      expect(results[idx]?.isOnline).toBe(false);
      expect(
        results[idx]?.networkPathTrace?.traceRoute?.failureMessage,
      ).toContain("limit of 2 concurrent traceroutes");
    }

    // After slots are freed, a subsequent failed check runs traceroute normally again.
    traceSpy.mockResolvedValueOnce(makeTrace("10.0.0.6"));
    const nextResult: ProbeMonitorResponse | null =
      await MonitorUtil.probeMonitorStep({
        monitorStep: makePingStep("10.0.0.6"),
        monitorType: MonitorType.Ping,
        monitorId: ObjectID.generate(),
        projectId: ObjectID.generate(),
      });

    expect(traceSpy).toHaveBeenCalledTimes(3);
    expect(MonitorUtil.getActiveTracerouteCount()).toBe(0);
    expect(nextResult?.networkPathTrace?.traceRoute?.isComplete).toBe(true);
  });
});
