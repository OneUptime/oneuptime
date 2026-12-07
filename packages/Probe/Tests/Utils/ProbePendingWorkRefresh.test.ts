process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";

import ProbePendingWorkGate, {
  INTERACTIVE_PENDING_WORK_FALLBACK_INTERVAL_MS,
  PENDING_WORK_FALLBACK_TOLERANCE_MS,
} from "../../Utils/ProbePendingWorkGate";
import ServerBusy from "../../Utils/ServerBusy";
import { refreshPendingWork } from "../../Jobs/PendingWorkRefresh";
import ProbePendingWorkUtil, {
  MAX_PROBE_PENDING_WORK_REFRESH_MS,
  MIN_PROBE_PENDING_WORK_REFRESH_MS,
  PROBE_PENDING_WORK_DUE_IN_FIELD,
  PROBE_PENDING_WORK_FIELD,
  PROBE_PENDING_WORK_REFRESH_FIELD,
  PROBE_PENDING_WORK_REFRESH_INTERVAL_MS,
  PROBE_PENDING_WORK_REFRESH_ROUTE,
  ProbePendingWorkFeature,
} from "Common/Types/Probe/ProbePendingWork";
import ProbePendingWorkState, {
  ProbePendingWork,
} from "Common/Server/Utils/Probe/ProbePendingWorkState";
import API from "Common/Utils/API";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * WORK CREATED FROM THE DASHBOARD REACHES AN IDLE PROBE IN SECONDS
 * (OneUptime issue #12300).
 *
 * The hints that let an idle probe skip its polls came with /alive, once a
 * minute, and a feature told "nothing" was polled only at its fallback: a
 * Test Monitor, a ping or a packet capture waited up to a minute, a
 * connection test up to five. The server now marks the feature pending when
 * such work is created, says how often the probe may ask for its hints
 * between heartbeats, and the probe asks that often - one request for every
 * feature - and wakes a feature's job the moment its hint turns to "work".
 */

const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;
const MONITOR_TESTS: ProbePendingWorkFeature =
  ProbePendingWorkFeature.MonitorTests;

function answer(data: {
  flags: Partial<Record<ProbePendingWorkFeature, boolean>>;
  refreshInMs?: unknown;
}): JSONObject {
  const response: JSONObject = {
    [PROBE_PENDING_WORK_FIELD]: data.flags as JSONObject,
  };

  if (data.refreshInMs !== undefined) {
    response[PROBE_PENDING_WORK_REFRESH_FIELD] = data.refreshInMs as number;
  }

  return response;
}

describe("ProbePendingWorkGate: fresh hints between heartbeats (#12300)", () => {
  beforeEach(() => {
    ProbePendingWorkGate.reset();
  });

  afterEach(() => {
    ProbePendingWorkGate.reset();
  });

  test("asks as often as the server says, and not before; a server that says nothing is never asked", () => {
    const t0: number = 50_000_000;

    ProbePendingWorkGate.updateFromAliveResponse(
      answer({ flags: { [MONITOR_TESTS]: false } }),
      t0,
    );
    expect(ProbePendingWorkGate.getRefreshInMs()).toBeNull();
    expect(ProbePendingWorkGate.shouldRefresh(t0 + MINUTE)).toBe(false);

    ProbePendingWorkGate.updateFromAliveResponse(
      answer({
        flags: { [MONITOR_TESTS]: false },
        refreshInMs: PROBE_PENDING_WORK_REFRESH_INTERVAL_MS,
      }),
      t0,
    );
    expect(ProbePendingWorkGate.getRefreshInMs()).toBe(10 * SECOND);
    expect(ProbePendingWorkGate.shouldRefresh(t0)).toBe(true);

    ProbePendingWorkGate.markRefreshAsked(t0);
    expect(ProbePendingWorkGate.shouldRefresh(t0 + 5 * SECOND)).toBe(false);
    // A 10-second job whose timer fires a little early still asks.
    expect(
      ProbePendingWorkGate.shouldRefresh(
        t0 + 10 * SECOND - PENDING_WORK_FALLBACK_TOLERANCE_MS,
      ),
    ).toBe(true);
    // A clock that went back asks again.
    expect(ProbePendingWorkGate.shouldRefresh(t0 - SECOND)).toBe(true);
  });

  test("without hints - polling every feature at every tick - there is nothing to refresh", () => {
    ProbePendingWorkGate.updateFromAliveResponse(
      { [PROBE_PENDING_WORK_REFRESH_FIELD]: 10 * SECOND },
      1_000,
    );

    expect(ProbePendingWorkGate.getRefreshInMs()).toBe(10 * SECOND);
    expect(ProbePendingWorkGate.shouldRefresh(1_000)).toBe(false);
  });

  test("reads the interval defensively: held between 5 seconds and 10 minutes, nonsense is none", () => {
    const read: (value: unknown) => number | null = (
      value: unknown,
    ): number | null => {
      return ProbePendingWorkUtil.extractRefreshInMsFromAliveResponse({
        [PROBE_PENDING_WORK_REFRESH_FIELD]: value,
      });
    };

    expect(read(10_000)).toBe(10_000);
    expect(read(10_000.9)).toBe(10_000);
    expect(read(1)).toBe(MIN_PROBE_PENDING_WORK_REFRESH_MS);
    expect(read(24 * 60 * MINUTE)).toBe(MAX_PROBE_PENDING_WORK_REFRESH_MS);
    expect(read(0)).toBeNull();
    expect(read(-10_000)).toBeNull();
    expect(read("10000")).toBeNull();
    expect(read(Number.NaN)).toBeNull();
    expect(read(Number.POSITIVE_INFINITY)).toBeNull();
    expect(read(undefined)).toBeNull();
    expect(
      ProbePendingWorkUtil.extractRefreshInMsFromAliveResponse(null),
    ).toBeNull();
    expect(
      ProbePendingWorkUtil.extractRefreshInMsFromAliveResponse([10_000]),
    ).toBeNull();
  });

  test("stops asking a server without the route, until an answer says to ask again", () => {
    ProbePendingWorkGate.updateFromAliveResponse(
      answer({ flags: { [MONITOR_TESTS]: false }, refreshInMs: 10 * SECOND }),
      0,
    );
    ProbePendingWorkGate.stopRefreshing();
    expect(ProbePendingWorkGate.shouldRefresh(MINUTE)).toBe(false);

    ProbePendingWorkGate.updateFromAliveResponse(
      answer({ flags: { [MONITOR_TESTS]: false }, refreshInMs: 10 * SECOND }),
      MINUTE,
    );
    expect(ProbePendingWorkGate.shouldRefresh(MINUTE)).toBe(true);
  });

  test("wakes a feature's job when its hint turns from nothing to work, and only then", () => {
    const woken: Array<ProbePendingWorkFeature> = [];

    for (const feature of [
      MONITOR_TESTS,
      ProbePendingWorkFeature.VMware,
      ProbePendingWorkFeature.XcpNg,
    ]) {
      ProbePendingWorkGate.setWaker(feature, (): void => {
        woken.push(feature);
      });
    }

    // The first hints: the probe polled every feature until now.
    ProbePendingWorkGate.updateFromAliveResponse(
      answer({
        flags: {
          [MONITOR_TESTS]: true,
          [ProbePendingWorkFeature.VMware]: false,
        },
      }),
      0,
    );
    expect(woken).toEqual([]);

    ProbePendingWorkGate.updateFromAliveResponse(
      answer({
        flags: {
          // Still work: its job polls at every tick already.
          [MONITOR_TESTS]: true,
          // Nothing to work.
          [ProbePendingWorkFeature.VMware]: true,
          // No hint before: polled at every tick.
          [ProbePendingWorkFeature.XcpNg]: true,
        },
      }),
      10 * SECOND,
    );
    expect(woken).toEqual([ProbePendingWorkFeature.VMware]);

    // Back to nothing, then work again: woken again.
    ProbePendingWorkGate.updateFromAliveResponse(
      answer({ flags: { [ProbePendingWorkFeature.VMware]: false } }),
      20 * SECOND,
    );
    ProbePendingWorkGate.updateFromAliveResponse(
      answer({ flags: { [ProbePendingWorkFeature.VMware]: true } }),
      30 * SECOND,
    );
    expect(woken).toEqual([
      ProbePendingWorkFeature.VMware,
      ProbePendingWorkFeature.VMware,
    ]);
  });

  test("a waker that throws stops neither the answer being read nor the other wakers", () => {
    const woken: Array<ProbePendingWorkFeature> = [];

    ProbePendingWorkGate.setWaker(MONITOR_TESTS, (): void => {
      throw new Error("could not wake");
    });
    ProbePendingWorkGate.setWaker(ProbePendingWorkFeature.VMware, (): void => {
      woken.push(ProbePendingWorkFeature.VMware);
    });

    ProbePendingWorkGate.updateFromAliveResponse(
      answer({
        flags: {
          [MONITOR_TESTS]: false,
          [ProbePendingWorkFeature.VMware]: false,
        },
      }),
      0,
    );

    expect(() => {
      ProbePendingWorkGate.updateFromAliveResponse(
        answer({
          flags: {
            [MONITOR_TESTS]: true,
            [ProbePendingWorkFeature.VMware]: true,
          },
        }),
        SECOND,
      );
    }).not.toThrow();
    expect(woken).toEqual([ProbePendingWorkFeature.VMware]);
    expect(
      ProbePendingWorkGate.shouldPoll(MONITOR_TESTS, { nowMs: SECOND }),
    ).toBe(true);
  });
});

describe("the refresh job (#12300)", () => {
  // API.fetch as spyOn reads it: its type parameter at its constraint.
  let fetchSpy: SpyInstance<
    (...args: Parameters<typeof API.fetch>) => ReturnType<typeof API.fetch>
  >;

  beforeEach(() => {
    ProbePendingWorkGate.reset();
    ServerBusy.reset();
    fetchSpy = jest.spyOn(API, "fetch");
  });

  afterEach(() => {
    jest.restoreAllMocks();
    ProbePendingWorkGate.reset();
    ServerBusy.reset();
  });

  function holdHints(): void {
    ProbePendingWorkGate.updateFromAliveResponse(
      answer({
        flags: { [MONITOR_TESTS]: false },
        refreshInMs: 10 * SECOND,
      }),
    );
  }

  test("asks nothing of a server that did not say to, or while the probe holds no hints", async () => {
    await refreshPendingWork();
    expect(fetchSpy).not.toHaveBeenCalled();

    ProbePendingWorkGate.updateFromAliveResponse(
      answer({ flags: { [MONITOR_TESTS]: false } }),
    );
    await refreshPendingWork();
    expect(fetchSpy).not.toHaveBeenCalled();
  });

  test("asks POST /probe/pending-work as the probe, reads the answer like /alive's, and wakes the job of work just created", async () => {
    holdHints();
    const woken: Array<ProbePendingWorkFeature> = [];
    ProbePendingWorkGate.setWaker(MONITOR_TESTS, (): void => {
      woken.push(MONITOR_TESTS);
    });

    fetchSpy.mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        {
          [PROBE_PENDING_WORK_FIELD]: {
            [MONITOR_TESTS]: true,
            [ProbePendingWorkFeature.VMware]: false,
          },
          [PROBE_PENDING_WORK_DUE_IN_FIELD]: {
            [ProbePendingWorkFeature.VMware]: 30_000,
          },
          [PROBE_PENDING_WORK_REFRESH_FIELD]: 15 * SECOND,
        },
        {},
      ) as never,
    );

    const before: number = Date.now();
    await refreshPendingWork();

    expect(fetchSpy).toHaveBeenCalledTimes(1);
    const request: {
      method: HTTPMethod;
      url: URL;
      data: JSONObject;
    } = fetchSpy.mock.calls[0]![0] as unknown as {
      method: HTTPMethod;
      url: URL;
      data: JSONObject;
    };
    expect(request.method).toBe(HTTPMethod.POST);
    expect(request.url.toString()).toContain(PROBE_PENDING_WORK_REFRESH_ROUTE);
    expect(request.data["probeKey"]).toBe("test-probe-key");
    expect(request.data["probeId"]).toBe(
      "11111111-2222-3333-4444-555555555555",
    );

    expect(woken).toEqual([MONITOR_TESTS]);
    expect(ProbePendingWorkGate.shouldPoll(MONITOR_TESTS)).toBe(true);
    expect(
      ProbePendingWorkGate.getDueAtMs(ProbePendingWorkFeature.VMware),
    ).toBeGreaterThanOrEqual(before + 30_000);
    expect(ProbePendingWorkGate.getRefreshInMs()).toBe(15 * SECOND);

    // Asked just now: the next tick does not ask again.
    await refreshPendingWork();
    expect(fetchSpy).toHaveBeenCalledTimes(1);
  });

  test("a server with no such route after all (404): the probe stops asking", async () => {
    holdHints();
    fetchSpy.mockResolvedValue(
      new HTTPErrorResponse(404, { message: "Not Found" }, {}) as never,
    );

    await refreshPendingWork();

    expect(fetchSpy).toHaveBeenCalledTimes(1);
    expect(ProbePendingWorkGate.shouldRefresh(Date.now() + MINUTE)).toBe(false);
    // The hints it held stand, to go stale as /alive's would.
    expect(
      ProbePendingWorkGate.shouldPoll(MONITOR_TESTS, { nowMs: Date.now() }),
    ).toBe(true);
  });

  test("a busy server (429): the hints stand, and the probe waits as it asked", async () => {
    holdHints();
    ProbePendingWorkGate.markPolled(MONITOR_TESTS);
    fetchSpy.mockResolvedValue(
      new HTTPErrorResponse(429, { message: "busy" }, {}) as never,
    );

    await refreshPendingWork();

    expect(ServerBusy.isBackingOff("pending work")).toBe(true);
    expect(ProbePendingWorkGate.shouldPoll(MONITOR_TESTS)).toBe(false);

    // Not asked again while it waits, though an interval has passed.
    ProbePendingWorkGate.markRefreshAsked(0);
    await refreshPendingWork();
    expect(fetchSpy).toHaveBeenCalledTimes(1);
  });

  test("a failed request or a server error: the hints stand, and the probe asks again later", async () => {
    holdHints();
    ProbePendingWorkGate.markPolled(MONITOR_TESTS);

    fetchSpy.mockRejectedValueOnce(new Error("ECONNREFUSED") as never);
    await expect(refreshPendingWork()).resolves.toBeUndefined();
    expect(ProbePendingWorkGate.shouldPoll(MONITOR_TESTS)).toBe(false);

    ProbePendingWorkGate.markRefreshAsked(0);
    fetchSpy.mockResolvedValueOnce(
      new HTTPErrorResponse(500, { message: "oops" }, {}) as never,
    );
    await refreshPendingWork();
    expect(fetchSpy).toHaveBeenCalledTimes(2);
    expect(ProbePendingWorkGate.shouldPoll(MONITOR_TESTS)).toBe(false);
    expect(ProbePendingWorkGate.getRefreshInMs()).toBe(10 * SECOND);
  });
});

/*
 * A probe and its server, minute after minute, for Test Monitors: the
 * server keeps its hints as ProbePendingWorkHints does (ProbePendingWorkState)
 * - a test's create marks it pending, a poll stamps what it found with when
 * it started - and the probe asks /alive every minute, asks for its hints
 * every 10 seconds when told to, runs its 10-second job through the gate,
 * and wakes it when the hint turns to "work".
 */

interface SimTest {
  createdAtMs: number;
  claimedAtMs: number | null;
}

interface SimResult {
  tests: Array<SimTest>;
  claimTimesMs: Array<number>;
  refreshTimesMs: Array<number>;
  wakeTimesMs: Array<number>;
}

function simulateTestMonitors(data: {
  createdAtMs: Array<number>;
  aliveOffsetMs: number;
  refreshOffsetMs: number;
  jobOffsetMs: number;
  minutes: number;
  serverSaysRefresh: boolean;
  // How long after its claim a poll's outcome lands in Redis.
  outcomeWriteDelayMs: number;
}): SimResult {
  const start: number = 1_700_000_000_000;
  const endMs: number = start + data.minutes * MINUTE;
  const hash: Record<string, string> = {};
  const tests: Array<SimTest> = data.createdAtMs.map((at: number) => {
    return { createdAtMs: start + at, claimedAtMs: null };
  });
  const claimTimesMs: Array<number> = [];
  const refreshTimesMs: Array<number> = [];
  const wakeTimesMs: Array<number> = [];
  let isTickRunning: boolean = false;
  let isRunAgainRequested: boolean = false;

  interface SimEvent {
    atMs: number;
    order: number;
    run: (nowMs: number) => void;
  }

  const queue: Array<SimEvent> = [];
  let order: number = 0;

  const schedule: (atMs: number, run: (nowMs: number) => void) => void = (
    atMs: number,
    run: (nowMs: number) => void,
  ): void => {
    queue.push({ atMs, order: order++, run });
  };

  const write: (fields: Array<string>) => void = (
    fields: Array<string>,
  ): void => {
    for (let i: number = 0; i < fields.length; i += 2) {
      hash[fields[i]!] = fields[i + 1]!;
    }
  };

  const serverAnswer: (nowMs: number) => JSONObject = (
    nowMs: number,
  ): JSONObject => {
    const pendingWork: ProbePendingWork | null =
      ProbePendingWorkState.read(hash);

    if (!pendingWork) {
      return {};
    }

    const response: JSONObject = ProbePendingWorkState.toResponse(
      pendingWork,
      nowMs,
    );

    if (!data.serverSaysRefresh) {
      delete response[PROBE_PENDING_WORK_REFRESH_FIELD];
    }

    return response;
  };

  /*
   * One tick of the job, on its schedule or woken, as BasicCron runs it:
   * never two at once, a scheduled tick skipped while one runs, a woken one
   * run once more when it ends. Through the gate, it claims every test
   * saved by the time its claim reads the database.
   */
  const runTick: (nowMs: number, isWoken: boolean) => void = (
    nowMs: number,
    isWoken: boolean,
  ): void => {
    if (isTickRunning) {
      if (isWoken) {
        isRunAgainRequested = true;
      }

      return;
    }

    if (!ProbePendingWorkGate.shouldPoll(MONITOR_TESTS, { nowMs })) {
      return;
    }

    ProbePendingWorkGate.markPolled(MONITOR_TESTS, nowMs);
    isTickRunning = true;

    const pollStartedAtMs: number = nowMs + 20;

    schedule(pollStartedAtMs + 100, (claimNowMs: number): void => {
      claimTimesMs.push(claimNowMs);

      const claimed: Array<SimTest> = tests.filter((test: SimTest) => {
        return test.claimedAtMs === null && test.createdAtMs <= claimNowMs;
      });

      for (const test of claimed) {
        test.claimedAtMs = claimNowMs;
      }

      schedule(claimNowMs + data.outcomeWriteDelayMs, (): void => {
        write(
          ProbePendingWorkState.getPollOutcomeFields({
            feature: MONITOR_TESTS,
            hasWork: claimed.length > 0,
            pollStartedAtMs,
          }),
        );
      });

      // The probe runs what it was handed before the tick ends.
      const tickEndsAtMs: number =
        claimNowMs + (claimed.length > 0 ? 3 * SECOND : 50);

      schedule(tickEndsAtMs, (endedAtMs: number): void => {
        isTickRunning = false;

        if (isRunAgainRequested) {
          isRunAgainRequested = false;
          runTick(endedAtMs, true);
        }
      });
    });
  };

  ProbePendingWorkGate.setWaker(MONITOR_TESTS, (): void => {
    wakeTimesMs.push(currentMs);
    schedule(currentMs + 10, (nowMs: number): void => {
      runTick(nowMs, true);
    });
  });

  for (const test of tests) {
    // Saved, then marked: the create path's onCreateSuccess.
    schedule(test.createdAtMs + 5, (nowMs: number): void => {
      write(
        ProbePendingWorkState.getMarkPendingFields({
          feature: MONITOR_TESTS,
          markedAtMs: nowMs,
        }),
      );
    });
  }

  for (let at: number = start + data.aliveOffsetMs; at < endMs; at += MINUTE) {
    schedule(at, (nowMs: number): void => {
      const response: JSONObject = serverAnswer(nowMs + 30);
      schedule(nowMs + 60, (answeredMs: number): void => {
        ProbePendingWorkGate.updateFromAliveResponse(response, answeredMs);
      });
    });
  }

  for (
    let at: number = start + data.refreshOffsetMs;
    at < endMs;
    at += 10 * SECOND
  ) {
    schedule(at, (nowMs: number): void => {
      if (!ProbePendingWorkGate.shouldRefresh(nowMs)) {
        return;
      }

      ProbePendingWorkGate.markRefreshAsked(nowMs);
      refreshTimesMs.push(nowMs);
      const response: JSONObject = serverAnswer(nowMs + 30);
      schedule(nowMs + 60, (answeredMs: number): void => {
        ProbePendingWorkGate.updateFromAliveResponse(response, answeredMs);
      });
    });
  }

  for (
    let at: number = start + data.jobOffsetMs;
    at < endMs;
    at += 10 * SECOND
  ) {
    schedule(at, (nowMs: number): void => {
      runTick(nowMs, false);
    });
  }

  let currentMs: number = start;

  while (queue.length > 0) {
    let next: number = 0;

    for (let i: number = 1; i < queue.length; i++) {
      if (
        queue[i]!.atMs < queue[next]!.atMs ||
        (queue[i]!.atMs === queue[next]!.atMs &&
          queue[i]!.order < queue[next]!.order)
      ) {
        next = i;
      }
    }

    const event: SimEvent = queue.splice(next, 1)[0]!;

    if (event.atMs >= endMs) {
      continue;
    }

    currentMs = event.atMs;
    event.run(event.atMs);
  }

  return { tests, claimTimesMs, refreshTimesMs, wakeTimesMs };
}

function pickupDelaysOf(result: SimResult): Array<number> {
  return result.tests.map((test: SimTest) => {
    expect(test.claimedAtMs).not.toBeNull();
    return test.claimedAtMs! - test.createdAtMs;
  });
}

// Tests created through the run, at moments spread over the 10-second grid.
function creationTimes(): Array<number> {
  const times: Array<number> = [];

  for (let at: number = 3 * MINUTE + 1_234; at < 27 * MINUTE; at += 47_300) {
    times.push(at);
  }

  return times;
}

describe("a Test Monitor created on an idle probe, end to end through the hints (#12300)", () => {
  beforeEach(() => {
    ProbePendingWorkGate.reset();
  });

  afterEach(() => {
    ProbePendingWorkGate.reset();
  });

  test("is picked up within 15 seconds, whatever the moments the probe's jobs run at", () => {
    let worstMs: number = 0;
    let runs: number = 0;
    let wakes: number = 0;

    for (const aliveOffsetMs of [0, 17 * SECOND, 43_500]) {
      for (const refreshOffsetMs of [0, 3_300, 9_950]) {
        for (const jobOffsetMs of [0, 4_500, 9_990]) {
          ProbePendingWorkGate.reset();

          const result: SimResult = simulateTestMonitors({
            createdAtMs: creationTimes(),
            aliveOffsetMs,
            refreshOffsetMs,
            jobOffsetMs,
            minutes: 30,
            serverSaysRefresh: true,
            outcomeWriteDelayMs: 0,
          });

          worstMs = Math.max(worstMs, ...pickupDelaysOf(result));
          wakes += result.wakeTimesMs.length;
          runs++;
        }
      }
    }

    expect(runs).toBe(27);
    // The job was woken for the tests, not left to its fallback poll.
    expect(wakes).toBeGreaterThanOrEqual(27 * creationTimes().length * 0.9);
    expect(worstMs).toBeLessThanOrEqual(15 * SECOND);
    // About one refresh interval and a request: not a heartbeat's minute.
    expect(worstMs).toBeLessThanOrEqual(10 * SECOND + 500);
  });

  test("a poll whose claim ran just before the test was saved cannot clear its mark, however late its 'nothing' lands", () => {
    let worstMs: number = 0;

    for (const outcomeWriteDelayMs of [500, 2_000, 4_000]) {
      // Created in the window between a poll's claim and its write landing.
      const createdAtMs: Array<number> = [];

      for (let at: number = 3 * MINUTE; at < 27 * MINUTE; at += 61 * SECOND) {
        createdAtMs.push(at + 130 + (at % 7) * 50);
      }

      for (const jobOffsetMs of [0, 2_000, 7_000]) {
        ProbePendingWorkGate.reset();

        const delays: Array<number> = pickupDelaysOf(
          simulateTestMonitors({
            createdAtMs,
            aliveOffsetMs: 21 * SECOND,
            refreshOffsetMs: 6 * SECOND,
            jobOffsetMs,
            minutes: 30,
            serverSaysRefresh: true,
            outcomeWriteDelayMs,
          }),
        );

        worstMs = Math.max(worstMs, ...delays);
      }
    }

    expect(worstMs).toBeLessThanOrEqual(15 * SECOND);
  });

  test("an older server - no refresh - left the test to the heartbeat or the minute's fallback poll", () => {
    const delays: Array<number> = pickupDelaysOf(
      simulateTestMonitors({
        createdAtMs: creationTimes(),
        aliveOffsetMs: 17 * SECOND,
        refreshOffsetMs: 3_300,
        jobOffsetMs: 4_500,
        minutes: 30,
        serverSaysRefresh: false,
        outcomeWriteDelayMs: 0,
      }),
    );

    expect(Math.max(...delays)).toBeGreaterThan(30 * SECOND);
    expect(Math.max(...delays)).toBeLessThanOrEqual(
      INTERACTIVE_PENDING_WORK_FALLBACK_INTERVAL_MS + 10 * SECOND,
    );
  });

  test("an idle probe asks for its hints every 10 seconds, and claims no more often than its fallback poll", () => {
    const result: SimResult = simulateTestMonitors({
      createdAtMs: [],
      aliveOffsetMs: 17 * SECOND,
      refreshOffsetMs: 3_300,
      jobOffsetMs: 4_500,
      minutes: 30,
      serverSaysRefresh: true,
      outcomeWriteDelayMs: 0,
    });

    // About six requests a minute, each answered from Redis alone.
    expect(result.refreshTimesMs.length).toBeGreaterThanOrEqual(170);
    expect(result.refreshTimesMs.length).toBeLessThanOrEqual(180);

    // Claims: until the first hints, then one per fallback interval.
    const afterFirstHints: Array<number> = result.claimTimesMs.filter(
      (at: number) => {
        return at > 1_700_000_000_000 + MINUTE;
      },
    );
    expect(afterFirstHints.length).toBeLessThanOrEqual(30);

    for (let i: number = 1; i < afterFirstHints.length; i++) {
      expect(
        afterFirstHints[i]! - afterFirstHints[i - 1]!,
      ).toBeGreaterThanOrEqual(
        INTERACTIVE_PENDING_WORK_FALLBACK_INTERVAL_MS -
          PENDING_WORK_FALLBACK_TOLERANCE_MS,
      );
    }
  });
});
