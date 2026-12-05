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
import MonitorType from "Common/Types/Monitor/MonitorType";
import Sleep from "Common/Types/Sleep";
import logger from "Common/Server/Utils/Logger";
import Telemetry from "Common/Server/Utils/Telemetry";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import ServerBusy from "../../../Utils/ServerBusy";
import FakeMonitorClaimServer, {
  DueMonitor,
  MonitorListAsk,
  flushEventLoop,
  monitorIdOf,
} from "../../TestingUtils/FakeMonitorClaimServer";
import {
  FetchListAndProbe,
  getMonitorCheckSlots,
  getSplitMonitorCheckSlots,
  getSyntheticCheckSlots,
  getSyntheticRejectedCount,
  getSyntheticWaiterCount,
  isServerHoldingSyntheticLimit,
  resetProbeWorkerRunState,
  whenMonitorChecksSettle,
} from "../../../Jobs/Monitor/FetchList";

/*
 * A PROBE WHOSE SYNTHETIC LANE IS FULL, AGAINST A SERVER THAT HOLDS ITS
 * CLAIM TO THE ROOM THE PROBE SENDS (#12299).
 *
 * The probe holds room in its synthetic lane - 2 slots and a queue of 3
 * here - before it asks for monitors, and sends it as syntheticLimit. The
 * server (FakeMonitorClaimServer) hands out monitors as the claim does: the
 * longest due first, up to the limit, and no more synthetic monitors than
 * the room sent, leaving the rest due; it answers with the header that says
 * so. FetchListSyntheticBackpressure holds what the probe does against a
 * server from before #12299, which sends no header, and
 * FetchListSyntheticRoomAtDefaults the issue's probe at the default limits.
 */

describe("FetchList holds and sends its synthetic lane's room (#12299)", () => {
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
    server.answerDelay = null;
    await server.finishAllSyntheticChecks();
    await whenMonitorChecksSettle();
    resetProbeWorkerRunState();
    jest.restoreAllMocks();
  });

  test("asks with the lane's room, is handed no more synthetic monitors than that, and runs every one it is handed", async () => {
    server.addDue({
      count: 20,
      monitorType: MonitorType.SyntheticMonitor,
      prefix: 1,
    });

    await new FetchListAndProbe("Worker 1", 1).run();
    await flushEventLoop();

    // Room for 5: 2 slots and 3 places in the queue.
    expect(server.asks[0]).toEqual({ limit: 10, syntheticLimit: 5 });
    expect(isServerHoldingSyntheticLimit()).toBe(true);
    expect(server.syntheticHandedOut()).toHaveLength(5);

    // Two running, three waiting for a slot: none skipped.
    expect(getSyntheticCheckSlots().getInUse()).toBe(2);
    expect(getSyntheticWaiterCount()).toBe(3);
    expect(getSyntheticRejectedCount()).toBe(0);
    expect(server.syntheticPeak).toBe(2);

    // The fifteen it had no room for are still due at the server.
    expect(server.due).toHaveLength(15);

    // Every one handed out runs, as slots come free.
    await server.finishSyntheticChecks(5);
    await whenMonitorChecksSettle();
    expect([...server.checked].sort()).toEqual(
      server
        .syntheticHandedOut()
        .map((monitor: DueMonitor) => {
          return monitor.id;
        })
        .sort(),
    );
    expect(getSplitMonitorCheckSlots().getSyntheticHeld()).toBe(0);
  });

  test("with its synthetic lane full, the probe still asks, with no synthetic room, and checks its other monitors", async () => {
    server.addDue({
      count: 20,
      monitorType: MonitorType.SyntheticMonitor,
      prefix: 1,
    });

    await new FetchListAndProbe("Worker 1", 1).run();
    await flushEventLoop();
    expect(getSplitMonitorCheckSlots().isSyntheticSaturated()).toBe(true);

    // Website monitors come due behind the waiting synthetic ones.
    const website: Array<string> = server.addDue({
      count: 15,
      monitorType: MonitorType.Website,
      prefix: 2,
      dueAt: 100,
    });

    await new FetchListAndProbe("Worker 2", 2).run();
    await flushEventLoop();

    // It asked on, with no synthetic room, and was handed every Website monitor.
    expect(server.asks.slice(1)).toEqual([
      { limit: 10, syntheticLimit: 0 },
      { limit: 10, syntheticLimit: 0 },
    ]);
    for (const id of website) {
      expect(server.checked).toContain(id);
    }

    // No synthetic monitor was handed out without room, none skipped, none asked about in vain.
    expect(server.syntheticHandedOut()).toHaveLength(5);
    expect(getSyntheticRejectedCount()).toBe(0);
    expect(server.due).toHaveLength(15);

    // It says the synthetic ones wait, once.
    const laneFullWarnings: Array<unknown> = (
      logger.warn as unknown as { mock: { calls: Array<Array<unknown>> } }
    ).mock.calls.filter((call: Array<unknown>) => {
      return String(call[0]).includes(
        "synthetic monitors due for this probe wait at the server until it has room",
      );
    });
    expect(laneFullWarnings).toHaveLength(1);
  });

  test("workers asking at once each hold their own room: together they never take more than the lane has", async () => {
    server.addDue({
      count: 30,
      monitorType: MonitorType.SyntheticMonitor,
      prefix: 1,
    });

    let releaseAnswers: () => void = () => {};
    const answersHeld: Promise<void> = new Promise<void>(
      (resolve: () => void) => {
        releaseAnswers = resolve;
      },
    );
    server.answerDelay = (): Promise<void> => {
      return answersHeld;
    };

    const first: Promise<void> = new FetchListAndProbe("Worker 1", 1).run();
    const second: Promise<void> = new FetchListAndProbe("Worker 2", 2).run();
    await flushEventLoop();

    // Both asked before either was answered: 5 and 0, never 5 and 5.
    expect(server.asks).toHaveLength(2);
    expect(
      server.asks.reduce((sum: number, ask: MonitorListAsk): number => {
        return sum + (ask.syntheticLimit || 0);
      }, 0),
    ).toBeLessThanOrEqual(5);
    expect(getSplitMonitorCheckSlots().getSyntheticHeld()).toBe(5);

    server.answerDelay = null;
    releaseAnswers();
    await Promise.all([first, second]);
    await flushEventLoop();

    expect(server.syntheticHandedOut()).toHaveLength(5);
    expect(getSyntheticRejectedCount()).toBe(0);
    expect(getSyntheticCheckSlots().getInUse()).toBe(2);
    expect(getSyntheticWaiterCount()).toBe(3);
  });

  test("room the answer did not use goes back, and so does the room of a fetch that failed", async () => {
    server.addDue({
      count: 2,
      monitorType: MonitorType.SyntheticMonitor,
      prefix: 1,
    });

    await new FetchListAndProbe("Worker 1", 1).run();
    await flushEventLoop();

    // Room for 5 was sent; two synthetic monitors came back, and hold their places.
    expect(server.asks[0]!.syntheticLimit).toBe(5);
    expect(getSplitMonitorCheckSlots().getSyntheticHeld()).toBe(2);
    expect(getSplitMonitorCheckSlots().getSyntheticRoom()).toBe(3);

    server.failNextFetch = true;
    server.addDue({
      count: 2,
      monitorType: MonitorType.SyntheticMonitor,
      prefix: 2,
    });
    await new FetchListAndProbe("Worker 2", 2).run();
    await flushEventLoop();

    expect(server.asks[1]!.syntheticLimit).toBe(3);
    expect(getSplitMonitorCheckSlots().getSyntheticHeld()).toBe(2);
    expect(getMonitorCheckSlots().getInUse()).toBe(0);

    await server.finishSyntheticChecks(2);
    await whenMonitorChecksSettle();
    expect(getSplitMonitorCheckSlots().getSyntheticHeld()).toBe(0);
    expect(getSplitMonitorCheckSlots().getSyntheticRoom()).toBe(5);
  });

  test("an older server's answer, without the header, brings back the old backpressure; a newer one's ends it", async () => {
    server.holdsSyntheticLimit = false;
    server.addDue({
      count: 20,
      monitorType: MonitorType.SyntheticMonitor,
      prefix: 1,
    });

    await new FetchListAndProbe("Worker 1", 1).run();
    await flushEventLoop();

    // It handed out 10 for room for 5: five skipped, then no more asks while full.
    expect(isServerHoldingSyntheticLimit()).toBe(false);
    expect(server.asks).toHaveLength(1);
    expect(getSyntheticRejectedCount()).toBe(6);
    expect(getSyntheticWaiterCount()).toBe(3);

    // The server is upgraded; a check finishes, the probe asks again and hears the header.
    server.holdsSyntheticLimit = true;
    await server.finishSyntheticChecks(1);
    server.addDue({
      count: 12,
      monitorType: MonitorType.Website,
      prefix: 2,
      dueAt: 50,
    });

    await new FetchListAndProbe("Worker 2", 2).run();
    await flushEventLoop();
    expect(isServerHoldingSyntheticLimit()).toBe(true);

    // Now full again, it asks on with no synthetic room rather than stopping.
    const asked: number = server.asks.length;
    await new FetchListAndProbe("Worker 1", 1).run();
    await flushEventLoop();
    expect(server.asks.length).toBeGreaterThan(asked);
    expect(server.asks[server.asks.length - 1]!.syntheticLimit).toBe(0);
    expect(getSyntheticRejectedCount()).toBe(6);
  });

  /*
   * Against an older server, room held by a fetch still out is not the lane
   * being full: another worker asks on, and the synthetic monitors that
   * server hands out past the room it was sent take the lane's free places,
   * as they did before #12299 - only those past every place are skipped.
   */
  test("against an older server, a fetch still out holding the room does not stop another worker, and what it hands out takes the lane's free places", async () => {
    server.holdsSyntheticLimit = false;
    server.addDue({
      count: 6,
      monitorType: MonitorType.SyntheticMonitor,
      prefix: 1,
    });

    let releaseFirstAnswer: () => void = () => {};
    const firstAnswerHeld: Promise<void> = new Promise<void>(
      (resolve: () => void) => {
        releaseFirstAnswer = resolve;
      },
    );
    server.answerDelay = (askNumber: number): Promise<void> => {
      return askNumber === 1 ? firstAnswerHeld : Promise.resolve();
    };

    const first: Promise<void> = new FetchListAndProbe("Worker 1", 1).run();
    await flushEventLoop();
    expect(server.asks).toEqual([{ limit: 10, syntheticLimit: 5 }]);
    expect(getSplitMonitorCheckSlots().getSyntheticRoom()).toBe(0);

    await new FetchListAndProbe("Worker 2", 2).run();
    await flushEventLoop();

    // It asked, with no room to send, and was handed all six anyway.
    expect(server.asks[1]).toEqual({ limit: 10, syntheticLimit: 0 });
    expect(server.syntheticHandedOut()).toHaveLength(6);

    // Five took the lane's places - two running, three waiting - and the sixth, past them all, was skipped.
    expect(getSyntheticCheckSlots().getInUse()).toBe(2);
    expect(getSyntheticWaiterCount()).toBe(3);
    expect(getSyntheticRejectedCount()).toBe(1);

    // The first fetch comes back empty and gives its room back.
    releaseFirstAnswer();
    await first;
    await flushEventLoop();
    expect(getSplitMonitorCheckSlots().getSyntheticHeld()).toBe(5);

    await server.finishSyntheticChecks(5);
    await whenMonitorChecksSettle();
    expect(server.checked).toHaveLength(5);
    expect(getSplitMonitorCheckSlots().getSyntheticHeld()).toBe(0);
  });

  /*
   * The issue's probe, scaled to this lane: a hundred one-minute synthetic
   * monitors and twenty Website ones, minute after minute, with the lane
   * running a few synthetic checks a minute. Every synthetic monitor handed
   * out is checked - none skipped - and the Website monitors are handed
   * out and checked every minute, the lane full or not.
   */
  test("minute after minute with a hundred synthetic monitors: none handed out unchecked, and the others checked every minute", async () => {
    const synthetic: Array<string> = [];
    for (let index: number = 0; index < 100; index++) {
      synthetic.push(monitorIdOf(1, index));
    }
    const website: Array<string> = [];
    for (let index: number = 0; index < 20; index++) {
      website.push(monitorIdOf(2, index));
    }

    for (let minute: number = 0; minute < 6; minute++) {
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

      await new FetchListAndProbe("Worker 1", 1).run();
      await new FetchListAndProbe("Worker 2", 2).run();
      await flushEventLoop();

      // Every Website monitor was handed out and checked this minute.
      const checkedThisMinute: Array<string> =
        server.checked.slice(checkedBefore);
      for (const id of website) {
        expect(checkedThisMinute).toContain(id);
      }

      // The lane runs three synthetic checks a minute.
      await server.finishSyntheticChecks(3);
    }

    // Let every synthetic check handed out finish.
    await server.finishAllSyntheticChecks();
    await whenMonitorChecksSettle();

    const syntheticChecked: Array<string> = server.checked.filter(
      (id: string) => {
        return synthetic.includes(id);
      },
    );

    expect(server.syntheticHandedOut().length).toBeGreaterThan(5);
    expect(syntheticChecked).toHaveLength(server.syntheticHandedOut().length);
    expect(getSyntheticRejectedCount()).toBe(0);
    expect(server.syntheticPeak).toBeLessThanOrEqual(2);
  });
});
