// Set required env vars before importing modules that pull in Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";
// A probe's defaults: 10 workers, each asking for up to 50 monitors.
process.env["PROBE_MONITORING_WORKERS"] = "10";
process.env["PROBE_MONITOR_FETCH_LIMIT"] = "50";
process.env["PROBE_MONITOR_CHECK_TIMEOUT_IN_MS"] = "30000";

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import ProbePendingWorkState, {
  ProbePendingWork,
} from "Common/Server/Utils/Probe/ProbePendingWorkState";
import logger from "Common/Server/Utils/Logger";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import Dictionary from "Common/Types/Dictionary";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import { JSONObject } from "Common/Types/JSON";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ProbeMonitorsDue from "Common/Types/Probe/ProbeMonitorsDue";
import {
  PROBE_PENDING_WORK_REFRESH_ROUTE,
  ProbePendingWorkFeature,
} from "Common/Types/Probe/ProbePendingWork";
import API from "Common/Utils/API";
import MonitorUtil from "../../../Utils/Monitors/Monitor";
import ProbePendingWorkGate from "../../../Utils/ProbePendingWorkGate";
import ServerBusy from "../../../Utils/ServerBusy";
import { refreshPendingWork } from "../../../Jobs/PendingWorkRefresh";
import InitJob, {
  MONITOR_FETCH_FALLBACK_INTERVAL_MS,
  MONITOR_FETCH_STAGGER_MAX_MS,
  getWorkerFetchOffsetsMs,
  resetProbeWorkerRunState,
  whenMonitorChecksSettle,
} from "../../../Jobs/Monitor/FetchList";

/*
 * A PROBE ASKS FOR ITS MONITORS WHEN ONE IS DUE (OneUptime issue #12311).
 *
 * Each of a probe's workers - ten by default - asked the server for its due
 * monitors at its own moment of every minute (ProbeFetchMoments), and each
 * ask is a claim statement on Postgres. A probe whose monitors run every
 * ten minutes asked a hundred times in those ten minutes, and was handed
 * monitors once: 5,000 idle probes made 50,000 claims a minute, nearly all
 * of them for nothing.
 *
 * The answer to an ask that handed out every monitor that was due now says
 * when the probe's next one comes due (ProbeMonitorsDue), and a worker
 * whose moment comes before it does not ask (ProbePendingWorkGate). What
 * makes a monitor due early - one added, switched back on, its interval
 * changed - marks the probe pending, and the probe's hints, refreshed every
 * ten seconds (Jobs/PendingWorkRefresh), say so. A fallback ask comes every
 * five minutes whatever they say.
 *
 * This runs the probe's own job - the cron's function, its ten workers,
 * their moments, their check slots - and its own refresh of the hints, on a
 * fake clock, against a server that claims as OneUptime's does (the oldest
 * due first, up to the limit asked, each claimed monitor stamped with the
 * next run of its interval), answers as #12311 does, and keeps the probe's
 * hints in a stand-in for Valkey as ProbePendingWorkHints does, read by
 * ProbePendingWorkState itself. It counts the asks and measures the time
 * between each monitor's checks:
 *
 *   - monitors every ten minutes: two asks in ten minutes, not a hundred;
 *   - monitors every minute: one ask a minute, not ten, and each checked a
 *     minute apart, as before;
 *   - a server that does not say, or hints the probe cannot get (Valkey
 *     down): every worker asks at its moment of every minute, as before;
 *   - a monitor added while the probe waits: checked within seconds; and
 *     one made due with no mark: by the probe's next ask, five minutes at
 *     the most;
 *   - a busy probe: full batches keep it asking, as before.
 */

type CapturedCronJob = {
  jobName: string;
  runFunction: PromiseVoidFunction;
};

const mockCapturedCronJobs: Array<CapturedCronJob> = [];

jest.mock("Common/Server/Utils/BasicCron", () => {
  return {
    __esModule: true,
    default: (props: CapturedCronJob): void => {
      mockCapturedCronJobs.push(props);
    },
  };
});

const SECOND_MS: number = 1000;
const MINUTE_MS: number = 60 * SECOND_MS;
const START: number = Date.UTC(2026, 11, 3, 10, 0, 0);
const WORKERS: number = 10;
// How finely the fake clock moves: what a time measured here may be off by.
const STEP_MS: number = 50;
const CHECK_MS: number = 300;
// The time between two workers' moments of the minute.
const WORKER_STEP_MS: number = MONITOR_FETCH_STAGGER_MAX_MS / WORKERS;
const PROJECT_ID: string = "99999999-0000-4000-8000-000000000000";

/*
 * Which OneUptime the probe talks to: one from #12311 on, which says when
 * the probe's next monitor comes due and keeps a hint for its monitors;
 * one from #12300 on, with hints for the probe's other work but none for
 * its monitors and no due time; or one with no hints at all.
 */
type ServerRelease =
  | "says when monitors come due"
  | "hints without monitors"
  | "no hints";

interface FakeMonitor {
  intervalMinutes: number;
  nextPingAt: number;
}

// OneUptime's side of /monitor/list and of the hints, on the fake clock.
class FakeServer {
  public release: ServerRelease = "says when monitors come due";
  public isValkeyUp: boolean = true;
  public readonly asksAt: Array<number> = [];
  private readonly monitors: Map<string, FakeMonitor> = new Map();
  // The probe's pending-work hash in Valkey (ProbePendingWorkHints).
  private readonly hash: Record<string, string> = {};
  private added: number = 0;

  public constructor() {
    // What the probe's Test Monitor polls keep there.
    this.write(
      ProbePendingWorkState.getPollOutcomeFields({
        feature: ProbePendingWorkFeature.MonitorTests,
        hasWork: false,
        pollStartedAtMs: START - MINUTE_MS,
      }),
    );
  }

  public addMonitors(data: {
    count: number;
    intervalMinutes: number;
    dueAt: number;
  }): Array<string> {
    const ids: Array<string> = [];

    for (let index: number = 0; index < data.count; index++) {
      const id: string = `00000000-0000-4000-8000-${String(this.added++).padStart(12, "0")}`;
      this.monitors.set(id, {
        intervalMinutes: data.intervalMinutes,
        nextPingAt: data.dueAt,
      });
      ids.push(id);
    }

    return ids;
  }

  // What MonitorProbeService.markProbesPending writes when a monitor is made due early.
  public markMonitorsPending(): void {
    if (this.release !== "says when monitors come due" || !this.isValkeyUp) {
      return;
    }

    this.write(
      ProbePendingWorkState.getMarkPendingFields({
        feature: ProbePendingWorkFeature.Monitors,
        markedAtMs: Date.now(),
      }),
    );
  }

  // The hints, as /alive and /probe/pending-work answer them.
  public hints(): JSONObject {
    if (this.release === "no hints" || !this.isValkeyUp) {
      return {};
    }

    const pendingWork: ProbePendingWork | null = ProbePendingWorkState.read(
      this.hash,
    );

    return pendingWork
      ? ProbePendingWorkState.toResponse(pendingWork, Date.now())
      : {};
  }

  public answer(options: { url: URL; data?: JSONObject }): unknown {
    const url: string = options.url.toString();

    if (url.includes(PROBE_PENDING_WORK_REFRESH_ROUTE)) {
      return new HTTPResponse<JSONObject>(200, this.hints(), {});
    }

    if (url.includes("/monitor/list")) {
      return this.claim(Number(options.data?.["limit"]));
    }

    throw new Error(`This server does not answer ${url}.`);
  }

  // /monitor/list: claimed as claimMonitorProbesForProbing claims, and answered as #12311 answers.
  private claim(limit: number): {
    data: Array<JSONObject>;
    headers: Dictionary<string>;
  } {
    const now: number = Date.now();
    this.asksAt.push(now);

    const claimed: Array<[string, FakeMonitor]> = Array.from(
      this.monitors.entries(),
    )
      .filter(([, monitor]: [string, FakeMonitor]): boolean => {
        return monitor.nextPingAt <= now;
      })
      .sort((a: [string, FakeMonitor], b: [string, FakeMonitor]): number => {
        return a[1].nextPingAt - b[1].nextPingAt;
      })
      .slice(0, limit);

    // Each one's next run: the next whole multiple of its interval.
    for (const [, monitor] of claimed) {
      const intervalMs: number = monitor.intervalMinutes * MINUTE_MS;
      monitor.nextPingAt =
        Math.floor(now / intervalMs) * intervalMs + intervalMs;
    }

    let headers: Dictionary<string> = {};

    if (this.release === "says when monitors come due") {
      const handedOutEverythingDue: boolean = claimed.length < limit;
      const upcoming: Array<number> = Array.from(this.monitors.values())
        .map((monitor: FakeMonitor): number => {
          return monitor.nextPingAt;
        })
        .filter((dueAt: number): boolean => {
          return dueAt > now;
        });

      headers = ProbeMonitorsDue.buildHeader({
        nextDueAt: !handedOutEverythingDue
          ? undefined
          : upcoming.length > 0
            ? new Date(Math.min(...upcoming))
            : null,
        now: new Date(now),
      });

      if (this.isValkeyUp) {
        this.write(
          ProbePendingWorkState.getPollOutcomeFields({
            feature: ProbePendingWorkFeature.Monitors,
            hasWork: !handedOutEverythingDue,
            pollStartedAtMs: now,
          }),
        );
      }
    }

    return {
      data: claimed.map(([id]: [string, FakeMonitor]): JSONObject => {
        return {
          _id: id,
          monitorType: MonitorType.Ping,
          projectId: PROJECT_ID,
        };
      }),
      headers,
    };
  }

  private write(fields: Array<string>): void {
    for (let index: number = 0; index + 1 < fields.length; index += 2) {
      this.hash[fields[index]!] = fields[index + 1]!;
    }
  }
}

let server: FakeServer = new FakeServer();
// When each monitor was checked, in order.
let checkedAt: Map<string, Array<number>> = new Map();

// Moves the fake clock in small steps, letting what each step settled run.
async function advance(milliseconds: number): Promise<void> {
  for (let moved: number = 0; moved < milliseconds; moved += STEP_MS) {
    jest.advanceTimersByTime(Math.min(STEP_MS, milliseconds - moved));

    for (let turn: number = 0; turn < 20; turn++) {
      await Promise.resolve();
    }

    await new Promise<void>((resolve: () => void) => {
      setImmediate(resolve);
    });
  }
}

interface Happening {
  at: number;
  run: () => void | Promise<void>;
}

/*
 * `minutes` of the probe's own jobs: the monitor fetch's cron at every
 * minute, the heartbeat once a minute (Jobs/Alive), and the hints between
 * heartbeats every ten seconds (Jobs/PendingWorkRefresh) - and whatever
 * else happens meanwhile.
 */
async function runMinutes(
  minutes: number,
  happenings: Array<Happening> = [],
): Promise<void> {
  InitJob();

  const job: CapturedCronJob = mockCapturedCronJobs.find(
    (captured: CapturedCronJob): boolean => {
      return captured.jobName === "Probe:MonitorFetchList";
    },
  )!;

  const fireCron: () => void = (): void => {
    void job.runFunction();
  };
  const heartbeat: () => void = (): void => {
    ProbePendingWorkGate.updateFromAliveResponse(server.hints());
  };

  // The heartbeat the probe sent as it started.
  heartbeat();

  const timeline: Array<Happening> = [...happenings];

  for (let minute: number = 0; minute < minutes; minute++) {
    const minuteStart: number = START + minute * MINUTE_MS;

    // The cron fires at the minute, a few milliseconds late.
    timeline.push({ at: minuteStart + 3, run: fireCron });
    timeline.push({ at: minuteStart + 20 * SECOND_MS, run: heartbeat });

    for (let second: number = 7; second < 60; second += 10) {
      timeline.push({
        at: minuteStart + second * SECOND_MS,
        run: refreshPendingWork,
      });
    }
  }

  timeline.sort((a: Happening, b: Happening): number => {
    return a.at - b.at;
  });

  for (const happening of timeline) {
    await advance(happening.at - Date.now());
    await happening.run();
  }

  await advance(START + minutes * MINUTE_MS - Date.now());
  // What is still being checked finishes.
  await advance(5 * CHECK_MS);
}

function asksBetween(from: number, to: number): number {
  return server.asksAt.filter((at: number): boolean => {
    return at >= from && at < to;
  }).length;
}

// The asks in each of the first `minutes` minutes.
function asksEachMinute(minutes: number): Array<number> {
  const asks: Array<number> = [];

  for (let minute: number = 0; minute < minutes; minute++) {
    asks.push(
      asksBetween(START + minute * MINUTE_MS, START + (minute + 1) * MINUTE_MS),
    );
  }

  return asks;
}

function gapsOf(times: Array<number>): Array<number> {
  const gaps: Array<number> = [];

  for (let index: number = 1; index < times.length; index++) {
    gaps.push(times[index]! - times[index - 1]!);
  }

  return gaps;
}

function timesOf(count: number, value: number): Array<number> {
  return new Array<number>(count).fill(value);
}

// The first worker's moment of the minute: a monitor due at the minute is asked for then.
function firstMomentMs(): number {
  return Math.min(...getWorkerFetchOffsetsMs());
}

function expectCheckedEvery(data: {
  ids: Array<string>;
  checks: number;
  intervalMs: number;
}): void {
  for (const id of data.ids) {
    const times: Array<number> = checkedAt.get(id) || [];

    expect(times).toHaveLength(data.checks);

    for (const gap of gapsOf(times)) {
      expect(Math.abs(gap - data.intervalMs)).toBeLessThanOrEqual(STEP_MS);
    }
  }
}

beforeEach(() => {
  jest.useFakeTimers({
    doNotFake: ["performance", "setImmediate", "nextTick", "queueMicrotask"],
  });
  jest.setSystemTime(START - 10 * SECOND_MS);

  resetProbeWorkerRunState();
  ProbePendingWorkGate.reset();
  ServerBusy.reset();
  mockCapturedCronJobs.length = 0;
  server = new FakeServer();
  checkedAt = new Map();

  jest.spyOn(API, "fetch").mockImplementation((async (options: {
    url: URL;
    data?: JSONObject;
  }): Promise<unknown> => {
    return server.answer(options);
  }) as never);

  jest
    .spyOn(MonitorUtil, "probeMonitor")
    .mockImplementation(async (monitor: Monitor): Promise<void> => {
      const id: string = monitor.id!.toString();
      checkedAt.set(id, [...(checkedAt.get(id) || []), Date.now()]);

      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, CHECK_MS);
      });
    });

  for (const level of ["debug", "info", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation(() => {
      return undefined as never;
    });
  }
});

afterEach(async () => {
  await advance(MINUTE_MS);
  await whenMonitorChecksSettle();
  resetProbeWorkerRunState();
  ProbePendingWorkGate.reset();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("a probe asks for its monitors when one is due (#12311)", () => {
  test("monitors every ten minutes: two asks in ten minutes - when they come due, and the fallback ask - and each checked ten minutes apart", async () => {
    const ids: Array<string> = server.addMonitors({
      count: 8,
      intervalMinutes: 10,
      dueAt: START,
    });

    await runMinutes(30);

    // Its first ten minutes: the asks before its hints said no monitor waits, too.
    expect(asksBetween(START, START + 10 * MINUTE_MS)).toBeLessThanOrEqual(4);

    for (const tenMinutes of [1, 2]) {
      expect(
        asksBetween(
          START + tenMinutes * 10 * MINUTE_MS,
          START + (tenMinutes + 1) * 10 * MINUTE_MS,
        ),
      ).toBe(2);
    }

    expectCheckedEvery({ ids, checks: 3, intervalMs: 10 * MINUTE_MS });

    // At the first moment after each comes due.
    for (const id of ids) {
      for (const [index, at] of checkedAt.get(id)!.entries()) {
        const dueAt: number = START + index * 10 * MINUTE_MS;

        expect(at).toBeGreaterThanOrEqual(dueAt);
        expect(at - dueAt).toBeLessThanOrEqual(firstMomentMs() + STEP_MS);
      }
    }
  });

  test("monitors every minute: one ask a minute, at the first moment after they come due, and each checked a minute apart", async () => {
    const ids: Array<string> = server.addMonitors({
      count: 8,
      intervalMinutes: 1,
      dueAt: START,
    });

    await runMinutes(10);

    const asks: Array<number> = asksEachMinute(10);

    expect(asks[0]).toBeLessThanOrEqual(2);
    expect(asks.slice(1)).toEqual(timesOf(9, 1));
    expectCheckedEvery({ ids, checks: 10, intervalMs: MINUTE_MS });
  });

  test("monitors of both intervals: one ask a minute, and each checked on its own interval", async () => {
    const everyMinute: Array<string> = server.addMonitors({
      count: 3,
      intervalMinutes: 1,
      dueAt: START,
    });
    const everyFive: Array<string> = server.addMonitors({
      count: 3,
      intervalMinutes: 5,
      dueAt: START,
    });

    await runMinutes(10);

    expect(asksEachMinute(10).slice(1)).toEqual(timesOf(9, 1));
    expectCheckedEvery({ ids: everyMinute, checks: 10, intervalMs: MINUTE_MS });
    expectCheckedEvery({
      ids: everyFive,
      checks: 2,
      intervalMs: 5 * MINUTE_MS,
    });
  });

  test.each(["hints without monitors", "no hints"] as Array<ServerRelease>)(
    "a server that does not say when they come due (%s): every worker asks at its moment of every minute, as before",
    async (release: ServerRelease) => {
      server.release = release;
      const ids: Array<string> = server.addMonitors({
        count: 8,
        intervalMinutes: 10,
        dueAt: START,
      });

      await runMinutes(11);

      // A hundred asks in ten minutes, for one batch of monitors.
      expect(asksEachMinute(11)).toEqual(timesOf(11, WORKERS));
      expectCheckedEvery({ ids, checks: 2, intervalMs: 10 * MINUTE_MS });
    },
  );

  test("Valkey down: no hints, and what the answers say changes nothing - every worker asks at its moment, as without them", async () => {
    const ids: Array<string> = server.addMonitors({
      count: 8,
      intervalMinutes: 1,
      dueAt: START,
    });

    await runMinutes(10, [
      {
        at: START + 3 * MINUTE_MS + 30 * SECOND_MS,
        run: (): void => {
          server.isValkeyUp = false;
        },
      },
    ]);

    const asks: Array<number> = asksEachMinute(10);

    expect(asks.slice(1, 3)).toEqual([1, 1]);
    // From the hints after it went down: every worker, every minute.
    expect(asks.slice(4)).toEqual(timesOf(6, WORKERS));
    expectCheckedEvery({ ids, checks: 10, intervalMs: MINUTE_MS });
  });

  test("a monitor added while the probe waits for its next one is checked within seconds: the server marks the probe pending, and its next hints say so", async () => {
    server.addMonitors({ count: 8, intervalMinutes: 10, dueAt: START });

    const addedAt: number = START + 3 * MINUTE_MS + 20 * SECOND_MS;
    let added: Array<string> = [];

    await runMinutes(10, [
      {
        at: addedAt,
        run: (): void => {
          added = server.addMonitors({
            count: 1,
            intervalMinutes: 1,
            dueAt: Date.now(),
          });
          server.markMonitorsPending();
        },
      },
    ]);

    const times: Array<number> = checkedAt.get(added[0]!) || [];

    // The hints within ten seconds, then the next worker's moment.
    expect(times[0]! - addedAt).toBeLessThanOrEqual(
      10 * SECOND_MS + WORKER_STEP_MS + STEP_MS,
    );

    // Then at every minute after, a minute apart.
    expect(times).toHaveLength(7);

    for (const gap of gapsOf(times).slice(1)) {
      expect(Math.abs(gap - MINUTE_MS)).toBeLessThanOrEqual(STEP_MS);
    }

    // Asked for once a minute from the minute after.
    expect(asksEachMinute(10).slice(5)).toEqual(timesOf(5, 1));
  });

  test("a monitor made due with no mark - one gone astray - waits for the probe's next ask: five minutes at the most", async () => {
    server.addMonitors({ count: 8, intervalMinutes: 10, dueAt: START });

    // Just after the fallback ask: the longest it can wait.
    const addedAt: number = START + 5 * MINUTE_MS + 30 * SECOND_MS;
    let added: Array<string> = [];

    await runMinutes(12, [
      {
        at: addedAt,
        run: (): void => {
          added = server.addMonitors({
            count: 1,
            intervalMinutes: 1,
            dueAt: Date.now(),
          });
        },
      },
    ]);

    const times: Array<number> = checkedAt.get(added[0]!) || [];

    expect(times.length).toBeGreaterThan(0);
    expect(times[0]! - addedAt).toBeLessThanOrEqual(
      MONITOR_FETCH_FALLBACK_INTERVAL_MS,
    );
    // And from then on, every minute.
    expect(times).toHaveLength(2);
  });

  test("a busy probe: its full batches keep it asking until one comes back short, and that one says when the next is due", async () => {
    const ids: Array<string> = server.addMonitors({
      count: 120,
      intervalMinutes: 1,
      dueAt: START,
    });

    await runMinutes(6);

    // 50, 50, then 20: three asks at the first moment of each minute.
    expect(asksEachMinute(6).slice(1)).toEqual(timesOf(5, 3));
    expectCheckedEvery({ ids, checks: 6, intervalMs: MINUTE_MS });
  });
});
