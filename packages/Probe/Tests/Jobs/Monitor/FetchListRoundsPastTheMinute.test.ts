// Set required env vars before importing modules that pull in Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";
// A custom probe's defaults: one worker of 10 monitors.
process.env["PROBE_MONITORING_WORKERS"] = "1";
process.env["PROBE_MONITOR_FETCH_LIMIT"] = "10";
process.env["PROBE_MONITOR_CHECK_TIMEOUT_IN_MS"] = "30000";

/*
 * The worker's moment is drawn once, as FetchList loads: pinned late in the
 * first 45 s of the minute (0.98 of it: 44.1 s), where the issue's probes
 * were, so a round of about 20 s runs past the next minute.
 */
const drawRandom: () => number = Math.random;
Math.random = (): number => {
  return 0.98;
};

import {
  afterAll,
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import { JSONObject } from "Common/Types/JSON";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorType from "Common/Types/Monitor/MonitorType";
import API from "Common/Utils/API";
import logger from "Common/Server/Utils/Logger";
import { SeededRandom, seededRandom } from "Common/Tests/Helpers/SeededRandom";
import MonitorUtil from "../../../Utils/Monitors/Monitor";
import ServerBusy from "../../../Utils/ServerBusy";
import InitJob, {
  getWorkerFetchOffsetsMs,
  getWorkersFetching,
  resetProbeWorkerRunState,
  whenMonitorChecksSettle,
} from "../../../Jobs/Monitor/FetchList";

Math.random = drawRandom;

/*
 * A PROBE WHOSE ROUND RUNS PAST THE NEXT MINUTE BRINGS ITS MOMENT EARLIER
 * (OneUptime issue #11508).
 *
 * Since #11358 each worker asks for its monitors at the same moment of every
 * minute. A worker whose moment plus its round - the time it takes to get
 * through what is due - passed the next minute:
 *
 *   - handed out, after the minute, the monitors it reached then, stamped
 *     with their next run after now, two minutes on: they missed a minute;
 *   - asked again after the minute for the ones it handed out before it,
 *     stamped for that minute: they were checked a second time, a round
 *     after the first;
 *   - was still fetching at the cron's next tick, so it skipped it and
 *     asked every other minute.
 *
 * This runs the probe's own job - its cron's function, its worker, its 10
 * check slots - on a fake clock for twenty minutes against a server that
 * claims as OneUptime's does: the oldest due first, up to the limit asked,
 * each claimed monitor stamped with its next whole minute after now. 400
 * one-minute monitors whose checks take 100 to 900 ms make a round of about
 * 20 s, from a moment of 44.1 s. Its measurements leave out the first two
 * minutes, whose round the probe could not have known was long.
 *
 * It uses only what the probe exported before #11508, so it runs against
 * the old job too. There every other tick was skipped and monitors missed
 * minutes and were checked twice within seconds, which the assertions name.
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
const START: number = Date.UTC(2026, 10, 27, 10, 0, 0);
const MINUTES: number = 20;
// The minutes measured: from the third on.
const FIRST_MEASURED_MINUTE: number = 2;
const MONITORS: number = 400;

// OneUptime's side of /monitor/list, on the fake clock.
class FakeServer {
  public readonly asksAt: Array<number> = [];
  private readonly nextPingAt: Map<string, number> = new Map<string, number>();

  public addMonitors(count: number): void {
    for (let index: number = 0; index < count; index++) {
      this.nextPingAt.set(
        `00000000-0000-4000-8000-${String(index).padStart(12, "0")}`,
        START,
      );
    }
  }

  public answer(options: { data?: JSONObject }): { data: Array<JSONObject> } {
    const now: number = Date.now();
    const limit: number = Number(options.data?.["limit"]);
    this.asksAt.push(now);

    const due: Array<string> = Array.from(this.nextPingAt.entries())
      .filter(([, dueAt]: [string, number]) => {
        return dueAt <= now;
      })
      .sort((a: [string, number], b: [string, number]) => {
        return a[1] - b[1];
      })
      .slice(0, limit)
      .map(([monitorId]: [string, number]) => {
        return monitorId;
      });

    const nextMinute: number =
      Math.floor(now / MINUTE_MS) * MINUTE_MS + MINUTE_MS;

    for (const monitorId of due) {
      this.nextPingAt.set(monitorId, nextMinute);
    }

    return {
      data: due.map((monitorId: string) => {
        return {
          _id: monitorId,
          monitorType: MonitorType.Ping,
          projectId: "99999999-0000-4000-8000-000000000000",
        };
      }),
    };
  }
}

let server: FakeServer = new FakeServer();
// When each monitor was checked, in order.
let checkedAt: Map<string, Array<number>> = new Map();
let checkRandom: SeededRandom = seededRandom(11508);
// The ticks the cron fired while the worker was still fetching: skipped.
let ticksSkipped: Array<number> = [];

// Moves the fake clock in small steps, letting what each step settled run.
async function advance(milliseconds: number): Promise<void> {
  const stepMs: number = 50;

  for (let moved: number = 0; moved < milliseconds; moved += stepMs) {
    jest.advanceTimersByTime(Math.min(stepMs, milliseconds - moved));

    for (let turn: number = 0; turn < 20; turn++) {
      await Promise.resolve();
    }

    await new Promise<void>((resolve: () => void) => {
      setImmediate(resolve);
    });
  }
}

// The probe's own job: its cron's function at every minute.
async function runMinutes(): Promise<void> {
  InitJob();

  const job: CapturedCronJob = mockCapturedCronJobs.find(
    (captured: CapturedCronJob): boolean => {
      return captured.jobName === "Probe:MonitorFetchList";
    },
  )!;

  for (let minute: number = 0; minute < MINUTES; minute++) {
    // The cron fires at the minute, a few milliseconds late.
    await advance(START + minute * MINUTE_MS + 3 - Date.now());

    if (getWorkersFetching() > 0) {
      ticksSkipped.push(minute);
    }

    void job.runFunction();
    await advance(MINUTE_MS - 3);
  }
}

interface Measured {
  ticksSkipped: number;
  // Monitor-minutes with no check started in them.
  minutesMissed: number;
  monitorsThatMissedOne: number;
  // Two checks of one monitor under half a minute apart.
  checkedTwiceWithinHalfAMinute: number;
  gapMinMs: number;
  gapP50Ms: number;
  gapP95Ms: number;
  gapMaxMs: number;
}

function percentile(sorted: Array<number>, share: number): number {
  if (sorted.length === 0) {
    return 0;
  }

  return sorted[
    Math.min(sorted.length - 1, Math.floor(share * sorted.length))
  ]!;
}

// What the run did from FIRST_MEASURED_MINUTE on.
function measure(): Measured {
  const fromMs: number = START + FIRST_MEASURED_MINUTE * MINUTE_MS;
  const toMs: number = START + MINUTES * MINUTE_MS;
  const gaps: Array<number> = [];
  let minutesMissed: number = 0;
  let monitorsThatMissedOne: number = 0;

  for (const times of checkedAt.values()) {
    const measured: Array<number> = times.filter((at: number): boolean => {
      return at >= fromMs && at < toMs;
    });
    let missed: number = 0;

    for (let minute: number = fromMs; minute < toMs; minute += MINUTE_MS) {
      if (
        !measured.some((at: number): boolean => {
          return at >= minute && at < minute + MINUTE_MS;
        })
      ) {
        missed++;
      }
    }

    minutesMissed += missed;
    monitorsThatMissedOne += missed > 0 ? 1 : 0;

    for (let index: number = 1; index < measured.length; index++) {
      gaps.push(measured[index]! - measured[index - 1]!);
    }
  }

  gaps.sort((a: number, b: number) => {
    return a - b;
  });

  return {
    ticksSkipped: ticksSkipped.filter((minute: number): boolean => {
      return minute >= FIRST_MEASURED_MINUTE;
    }).length,
    minutesMissed: minutesMissed,
    monitorsThatMissedOne: monitorsThatMissedOne,
    checkedTwiceWithinHalfAMinute: gaps.filter((gap: number): boolean => {
      return gap < MINUTE_MS / 2;
    }).length,
    gapMinMs: gaps[0] ?? 0,
    gapP50Ms: percentile(gaps, 0.5),
    gapP95Ms: percentile(gaps, 0.95),
    gapMaxMs: gaps[gaps.length - 1] ?? 0,
  };
}

/*
 * When the worker began a round, by the minute it began in, as a moment of
 * that minute: a round's asks follow on within seconds, and a new round
 * begins after a pause.
 */
function roundStarts(): Map<number, number> {
  const starts: Map<number, number> = new Map<number, number>();
  let lastAskAt: number = -Infinity;

  for (const at of server.asksAt) {
    if (at - lastAskAt > 5 * SECOND_MS) {
      const minute: number = Math.floor((at - START) / MINUTE_MS);

      if (!starts.has(minute)) {
        starts.set(minute, (at - START) % MINUTE_MS);
      }
    }

    lastAskAt = at;
  }

  return starts;
}

beforeEach(() => {
  jest.useFakeTimers({
    doNotFake: ["performance", "setImmediate", "nextTick", "queueMicrotask"],
  });
  jest.setSystemTime(START - 10 * SECOND_MS);

  resetProbeWorkerRunState();
  ServerBusy.reset();
  mockCapturedCronJobs.length = 0;
  server = new FakeServer();
  checkedAt = new Map();
  checkRandom = seededRandom(11508);
  ticksSkipped = [];

  jest.spyOn(API, "fetch").mockImplementation((async (options: {
    data?: JSONObject;
  }): Promise<unknown> => {
    return server.answer(options);
  }) as never);

  jest
    .spyOn(MonitorUtil, "probeMonitor")
    .mockImplementation(async (monitor: Monitor): Promise<void> => {
      const id: string = monitor.id!.toString();
      checkedAt.set(id, [...(checkedAt.get(id) || []), Date.now()]);

      // A website's answer: 100 to 900 ms.
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 100 + checkRandom(800));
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
  jest.useRealTimers();
  jest.restoreAllMocks();
});

afterAll(() => {
  Math.random = drawRandom;
});

describe("a probe of one worker whose round runs past the next minute (#11508)", () => {
  test("its moment was drawn late: 44.1 s into the minute", () => {
    expect(getWorkerFetchOffsetsMs()).toEqual([44100]);
  });

  test("after its first round it asks every minute, every monitor is checked every minute, a minute apart, and never twice within seconds", async () => {
    server.addMonitors(MONITORS);

    await runMinutes();

    const measured: Measured = measure();

    expect({
      ticksSkipped: measured.ticksSkipped,
      minutesMissed: measured.minutesMissed,
      monitorsThatMissedOne: measured.monitorsThatMissedOne,
      checkedTwiceWithinHalfAMinute: measured.checkedTwiceWithinHalfAMinute,
    }).toEqual({
      ticksSkipped: 0,
      minutesMissed: 0,
      monitorsThatMissedOne: 0,
      checkedTwiceWithinHalfAMinute: 0,
    });

    /*
     * A minute apart, give or take the checks before it in the round, and
     * the second a minute its moment moves back by while rounds are short.
     */
    expect(measured.gapMinMs).toBeGreaterThanOrEqual(MINUTE_MS - 3 * SECOND_MS);
    expect(measured.gapMaxMs).toBeLessThanOrEqual(MINUTE_MS + 4 * SECOND_MS);
    expect(Math.abs(measured.gapP50Ms - MINUTE_MS)).toBeLessThanOrEqual(
      2 * SECOND_MS,
    );
  });

  test("its moment comes earlier, so each round begins every minute and ends in it", async () => {
    server.addMonitors(MONITORS);

    await runMinutes();

    const starts: Map<number, number> = roundStarts();

    /*
     * The first round asked at the moment drawn - within the clock's 50 ms
     * steps - and ran into minute 1.
     */
    expect(starts.get(0)).toBeGreaterThanOrEqual(44100);
    expect(starts.get(0)).toBeLessThan(44100 + 50);
    expect(starts.has(1)).toBe(false);

    // From then on, a round every minute, earlier than drawn.
    for (
      let minute: number = FIRST_MEASURED_MINUTE;
      minute < MINUTES;
      minute++
    ) {
      expect(starts.get(minute)).toBeLessThan(44100 - 5 * SECOND_MS);
    }

    expect(getWorkerFetchOffsetsMs()[0]).toBeLessThan(44100 - 5 * SECOND_MS);

    // Each round ends in its minute: its last ask is in the minute it began in.
    const lastAskOfMinute: Map<number, number> = new Map<number, number>();

    for (const at of server.asksAt) {
      lastAskOfMinute.set(
        Math.floor((at - START) / MINUTE_MS),
        (at - START) % MINUTE_MS,
      );
    }

    for (
      let minute: number = FIRST_MEASURED_MINUTE;
      minute < MINUTES;
      minute++
    ) {
      expect(lastAskOfMinute.get(minute)).toBeGreaterThan(starts.get(minute)!);
      expect(lastAskOfMinute.get(minute)).toBeLessThan(MINUTE_MS);
      // A round asks again only within itself: nothing early in the minute.
      expect(
        server.asksAt.filter((at: number): boolean => {
          const moment: number = (at - START) % MINUTE_MS;

          return (
            Math.floor((at - START) / MINUTE_MS) === minute &&
            moment < starts.get(minute)!
          );
        }),
      ).toEqual([]);
    }
  });

  test("a probe whose round fits in its minute keeps the moment it drew", async () => {
    server.addMonitors(100);

    await runMinutes();

    expect(getWorkerFetchOffsetsMs()).toEqual([44100]);
    expect(measure()).toMatchObject({
      ticksSkipped: 0,
      minutesMissed: 0,
      checkedTwiceWithinHalfAMinute: 0,
    });
  });
});
