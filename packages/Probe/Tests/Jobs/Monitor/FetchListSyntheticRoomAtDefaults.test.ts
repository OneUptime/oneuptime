// Set required env vars before importing modules that pull in Config.ts. Every limit is left at its default.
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
import MonitorType from "Common/Types/Monitor/MonitorType";
import Sleep from "Common/Types/Sleep";
import logger from "Common/Server/Utils/Logger";
import Telemetry from "Common/Server/Utils/Telemetry";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import {
  PROBE_MONITORING_WORKERS,
  PROBE_MONITOR_FETCH_LIMIT,
  PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY,
  PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE,
} from "../../../Config";
import ServerBusy from "../../../Utils/ServerBusy";
import FakeMonitorClaimServer, {
  flushEventLoop,
  monitorIdOf,
} from "../../TestingUtils/FakeMonitorClaimServer";
import {
  FetchListAndProbe,
  getSplitMonitorCheckSlots,
  getSyntheticCheckSlots,
  getSyntheticRejectedCount,
  getSyntheticWaiterCount,
  resetProbeWorkerRunState,
  whenMonitorChecksSettle,
} from "../../../Jobs/Monitor/FetchList";

/*
 * THE PROBE OF ISSUE #12299, AT THE DEFAULT LIMITS: ten workers asking at
 * once for up to 50 monitors each, and a synthetic lane of 4 slots and a
 * queue of 16. It has a hundred one-minute synthetic monitors and three
 * hundred one-minute Website monitors; its lane runs eight synthetic checks
 * a minute (4 slots, 30 s a check).
 *
 * Before #12299 it took 20 synthetic monitors its first minute and skipped
 * every other one it was handed - each moved to its next check unchecked -
 * and, with the lane full, asked for no monitors at all, Website ones
 * included. Now no synthetic monitor is handed out without a place in the
 * lane, every one handed out is checked, the others wait due at the server,
 * and every Website monitor is checked every minute.
 */

/*
 * The defaults of a probe without a memory limit. With one, the probe fits
 * its synthetic lane to it (#12132), so the limit of whatever runs these
 * tests must not decide the lane they see.
 */
interface MemoryModule {
  default: { getContainerMemoryLimitInBytes: () => number | null };
}

jest.mock("Common/Server/Utils/Memory", () => {
  const actual: MemoryModule = jest.requireActual(
    "Common/Server/Utils/Memory",
  ) as MemoryModule;

  actual.default.getContainerMemoryLimitInBytes = (): number | null => {
    return null;
  };

  return actual;
});

const MINUTES: number = 10;
const SYNTHETIC_CHECKS_A_MINUTE: number = 8;

describe("a probe at the default limits with a hundred synthetic monitors (#12299)", () => {
  let server: FakeMonitorClaimServer;

  beforeEach(() => {
    resetProbeWorkerRunState();
    ServerBusy.reset();

    jest.spyOn(Sleep, "sleep").mockResolvedValue(undefined);
    jest.spyOn(logger, "warn").mockImplementation(() => {});
    jest.spyOn(logger, "error").mockImplementation(() => {});
    jest.spyOn(logger, "debug").mockImplementation(() => {});
    jest.spyOn(logger, "info").mockImplementation(() => {});
    jest.spyOn(Telemetry, "isMetricsEnabled").mockReturnValue(false);
    jest
      .spyOn(AppMetrics, "registerProbeSyntheticSlotGauges")
      .mockImplementation(() => {});

    server = new FakeMonitorClaimServer();
    server.install();
  });

  afterEach(async () => {
    server.due = [];
    await server.finishAllSyntheticChecks();
    await whenMonitorChecksSettle();
    resetProbeWorkerRunState();
    jest.restoreAllMocks();
  });

  test("the limits are the defaults", () => {
    expect(PROBE_MONITORING_WORKERS).toBe(10);
    expect(PROBE_MONITOR_FETCH_LIMIT).toBe(50);
    expect(PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY).toBe(4);
    expect(PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE).toBe(16);
    expect(getSplitMonitorCheckSlots().getSyntheticLaneSize()).toBe(20);
  });

  test("minute after minute: no synthetic monitor handed out unchecked, the lane never past its 20 places, and every Website monitor checked every minute", async () => {
    const synthetic: Array<string> = [];
    for (let index: number = 0; index < 100; index++) {
      synthetic.push(monitorIdOf(1, index));
    }
    const website: Array<string> = [];
    for (let index: number = 0; index < 300; index++) {
      website.push(monitorIdOf(2, index));
    }

    for (let minute: number = 0; minute < MINUTES; minute++) {
      // Due this minute: every monitor not handed out since it last came due.
      server.makeDue({
        ids: synthetic,
        monitorType: MonitorType.SyntheticMonitor,
        dueAt: minute * 1000,
      });
      server.makeDue({
        ids: website,
        monitorType: MonitorType.Website,
        dueAt: minute * 1000 + 1,
      });

      const checkedBefore: number = server.checked.length;
      const askedBefore: number = server.asks.length;

      // Every worker asks at once, as the cron starts them.
      const workers: Array<Promise<void>> = [];
      for (
        let worker: number = 1;
        worker <= PROBE_MONITORING_WORKERS;
        worker++
      ) {
        workers.push(new FetchListAndProbe(`Worker ${worker}`, worker).run());
      }
      await Promise.all(workers);
      await flushEventLoop();

      // Every Website monitor was handed out and checked this minute.
      const checkedThisMinute: Set<string> = new Set<string>(
        server.checked.slice(checkedBefore),
      );
      for (const id of website) {
        expect(checkedThisMinute.has(id)).toBe(true);
      }

      // The lane skips nothing, and never holds more than its places.
      expect(getSyntheticRejectedCount()).toBe(0);
      expect(
        getSyntheticCheckSlots().getInUse() + getSyntheticWaiterCount(),
      ).toBeLessThanOrEqual(20);
      expect(
        getSplitMonitorCheckSlots().getSyntheticHeld(),
      ).toBeLessThanOrEqual(20);

      // No worker asks in a loop: a short batch ends its round.
      expect(server.asks.length - askedBefore).toBeLessThanOrEqual(
        PROBE_MONITORING_WORKERS + Math.ceil(400 / PROBE_MONITOR_FETCH_LIMIT),
      );

      await server.finishSyntheticChecks(SYNTHETIC_CHECKS_A_MINUTE);
    }

    // The synthetic monitors it had no room for wait, due, at the server.
    expect(
      server.due.filter((monitor: { monitorType: MonitorType }) => {
        return monitor.monitorType === MonitorType.SyntheticMonitor;
      }).length,
    ).toBeGreaterThan(0);

    await server.finishAllSyntheticChecks();
    await whenMonitorChecksSettle();

    // Every synthetic monitor handed out was checked: none skipped.
    const syntheticChecked: number = server.checked.filter((id: string) => {
      return synthetic.includes(id);
    }).length;
    expect(syntheticChecked).toBe(server.syntheticHandedOut().length);

    // It took the lane's 20, then what the lane ran each minute.
    expect(server.syntheticHandedOut().length).toBe(
      20 + SYNTHETIC_CHECKS_A_MINUTE * (MINUTES - 1),
    );
    expect(getSyntheticRejectedCount()).toBe(0);
    expect(server.syntheticPeak).toBeLessThanOrEqual(4);
    expect(getSplitMonitorCheckSlots().getSyntheticHeld()).toBe(0);
  });
});
