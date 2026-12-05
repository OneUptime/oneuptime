// Set required env vars before importing modules that pull in Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";
// Docker Compose's global probe: 5 workers of 10 monitors each, 50 slots.
process.env["PROBE_MONITORING_WORKERS"] = "5";
process.env["PROBE_MONITOR_FETCH_LIMIT"] = "10";
/*
 * The probe's deadline for one check: 5 minutes here, past the four-minute
 * checks below, and reached in a test.
 */
process.env["PROBE_MONITOR_CHECK_TIMEOUT_IN_MS"] = "300000";
process.env["PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY"] = "2";
process.env["PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE"] = "2";
delete process.env["PROBE_ALLOW_PRIVATE_NETWORK_MONITORS"];

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

jest.mock("../../../Utils/OnlineCheck", () => {
  return {
    __esModule: true,
    default: {
      canProbeMonitorWebsiteMonitors: jest.fn(async (): Promise<boolean> => {
        return true;
      }),
    },
  };
});

type CapturedCronJob = {
  jobName: string;
  runFunction: () => Promise<void>;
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

import { JSONObject } from "Common/Types/JSON";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import URL from "Common/Types/API/URL";
import MonitorType from "Common/Types/Monitor/MonitorType";
import PositiveNumber from "Common/Types/PositiveNumber";
import ProbeSyntheticClaimLimit, {
  PROBE_SYNTHETIC_LIMIT_FIELD,
} from "Common/Types/Probe/ProbeSyntheticClaimLimit";
import WebsiteRequest from "Common/Types/WebsiteRequest";
import API from "Common/Utils/API";
import logger from "Common/Server/Utils/Logger";
import Telemetry from "Common/Server/Utils/Telemetry";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import MonitorUtil from "../../../Utils/Monitors/Monitor";
import WebsiteMonitor from "../../../Utils/Monitors/MonitorTypes/WebsiteMonitor";
import ServerBusy from "../../../Utils/ServerBusy";
import InitJob, {
  getChecksDeferredForRunningCheck,
  getChecksSupersededWhileWaiting,
  getMonitorCheckSlots,
  getMonitorsBeingChecked,
  getMonitorsWaitingForTheirCheck,
  getSplitMonitorCheckSlots,
  resetProbeWorkerRunState,
  whenMonitorChecksSettle,
} from "../../../Jobs/Monitor/FetchList";

/*
 * ONE CHECK OF A MONITOR AT A TIME (OneUptime issue #12298).
 *
 * The server moves a monitor it hands out to its next check time whether
 * or not the check it handed out has ended. A 1-minute Website monitor at a
 * black-holed address - four attempts of 60 s - was handed out again every
 * minute while one check ran: four or five checks of it at once, each in a
 * slot of its own, so a dozen dead monitors filled a 50-slot probe and
 * every other monitor on it was checked late.
 *
 * This runs the probe's own job - its cron's function, five workers, their
 * slots - on a fake clock, against a server that claims as OneUptime's
 * does: what is due, oldest first, each monitor it hands out moved to its
 * next check time.
 */

const SECOND_MS: number = 1000;
const MINUTE_MS: number = 60 * SECOND_MS;
const START: number = Date.UTC(2026, 11, 3, 10, 0, 0);
const PROJECT_ID: string = "99999999-0000-4000-8000-000000000000";

interface FakeMonitor {
  id: string;
  monitorType: MonitorType;
  monitoringInterval: string;
  everyMs: number;
  dueAt: number;
  // Bumped by an edit: each hand-out carries the monitor as it is then.
  version: number;
}

interface HandOut {
  id: string;
  at: number;
  version: number;
}

function idOf(prefix: number, index: number): string {
  return `${String(prefix).padStart(8, "0")}-0000-4000-8000-${String(index).padStart(12, "0")}`;
}

// OneUptime's side of /monitor/list, on the fake clock.
class FakeServer {
  public readonly handOuts: Array<HandOut> = [];
  private readonly monitors: Map<string, FakeMonitor> = new Map<
    string,
    FakeMonitor
  >();

  public add(data: {
    count: number;
    prefix: number;
    monitorType?: MonitorType;
    monitoringInterval?: string;
    everyMs?: number;
  }): Array<string> {
    const ids: Array<string> = [];

    for (let index: number = 0; index < data.count; index++) {
      const id: string = idOf(data.prefix, index);
      ids.push(id);
      this.monitors.set(id, {
        id: id,
        monitorType: data.monitorType || MonitorType.Website,
        monitoringInterval: data.monitoringInterval || "* * * * *",
        everyMs: data.everyMs || MINUTE_MS,
        dueAt: START,
        version: 1,
      });
    }

    return ids;
  }

  // A monitor switched back on, or moved to this probe: due now.
  public makeDueNow(id: string): void {
    this.monitors.get(id)!.dueAt = Date.now();
  }

  public edit(id: string): void {
    this.monitors.get(id)!.version++;
  }

  public handOutsOf(id: string): Array<HandOut> {
    return this.handOuts.filter((handOut: HandOut) => {
      return handOut.id === id;
    });
  }

  public answer(data: JSONObject): unknown {
    const now: number = Date.now();
    const limit: number = Number(data["limit"]);
    const syntheticLimit: number | undefined =
      ProbeSyntheticClaimLimit.readFromRequest(
        data[PROBE_SYNTHETIC_LIMIT_FIELD],
      );

    const due: Array<FakeMonitor> = Array.from(this.monitors.values())
      .filter((monitor: FakeMonitor) => {
        return monitor.dueAt <= now;
      })
      .sort((a: FakeMonitor, b: FakeMonitor) => {
        return a.dueAt - b.dueAt;
      });

    const batch: Array<FakeMonitor> = [];
    let synthetic: number = 0;

    for (const monitor of due) {
      if (batch.length >= limit) {
        break;
      }

      if (monitor.monitorType === MonitorType.SyntheticMonitor) {
        if (syntheticLimit !== undefined && synthetic >= syntheticLimit) {
          continue;
        }

        synthetic++;
      }

      batch.push(monitor);
    }

    // Each one handed out moves to its next check time, as the claim does.
    for (const monitor of batch) {
      monitor.dueAt =
        Math.floor(now / monitor.everyMs) * monitor.everyMs + monitor.everyMs;
      this.handOuts.push({ id: monitor.id, at: now, version: monitor.version });
    }

    return {
      data: batch.map((monitor: FakeMonitor): JSONObject => {
        return {
          _id: monitor.id,
          name: `version ${monitor.version}`,
          monitorType: monitor.monitorType,
          monitoringInterval: monitor.monitoringInterval,
          projectId: PROJECT_ID,
        };
      }),
      headers:
        syntheticLimit !== undefined
          ? ProbeSyntheticClaimLimit.buildAppliedHeader(syntheticLimit)
          : {},
    };
  }
}

interface CheckRun {
  id: string;
  version: string;
  startAt: number;
  endAt: number | null;
}

let server: FakeServer = new FakeServer();
let runs: Array<CheckRun> = [];
let runningById: Map<string, number> = new Map<string, number>();
let peakRunningById: Map<string, number> = new Map<string, number>();
// How a monitor's check runs, by its id; any other takes 300 ms.
let checkOf: Map<string, (monitor: Monitor) => Promise<void>> = new Map();
// Called after each step of the fake clock.
let onStep: (() => void) | null = null;

function sleepOnTheClock(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

// A check that takes `ms`, whatever its budget: one from before #12298.
function takes(ms: number): (monitor: Monitor) => Promise<void> {
  return async (): Promise<void> => {
    await sleepOnTheClock(ms);
  };
}

/*
 * A Website check at a black-holed address, with the default 60 s timeout
 * and 3 retries: WebsiteMonitor's own attempts and retries, within the
 * budget its probe gives it.
 */
async function deadWebsiteCheck(): Promise<void> {
  await WebsiteMonitor.ping(URL.fromString("http://1.1.1.1/black-hole"), {
    retry: 3,
    timeout: new PositiveNumber(60 * SECOND_MS),
    isOnlineCheckRequest: true,
  });
}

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

    onStep?.();
  }
}

async function advanceTo(at: number): Promise<void> {
  await advance(Math.max(0, at - Date.now()));
}

interface TimedAction {
  atMs: number;
  action: () => void;
}

// `minutes` of the probe's own job, its cron's function at every minute.
async function runMinutes(
  minutes: number,
  actions: Array<TimedAction> = [],
): Promise<void> {
  InitJob();

  const job: CapturedCronJob = mockCapturedCronJobs.find(
    (captured: CapturedCronJob): boolean => {
      return captured.jobName === "Probe:MonitorFetchList";
    },
  )!;

  const pending: Array<TimedAction> = [...actions].sort(
    (a: TimedAction, b: TimedAction) => {
      return a.atMs - b.atMs;
    },
  );

  for (let minute: number = 0; minute < minutes; minute++) {
    await advanceTo(START + minute * MINUTE_MS + 3);
    void job.runFunction();

    const minuteEnd: number = START + (minute + 1) * MINUTE_MS;

    while (pending.length > 0 && START + pending[0]!.atMs < minuteEnd) {
      const next: TimedAction = pending.shift()!;
      await advanceTo(START + next.atMs);
      next.action();
    }

    await advanceTo(minuteEnd);
  }
}

function runsOf(id: string): Array<CheckRun> {
  return runs.filter((run: CheckRun) => {
    return run.id === id;
  });
}

// The time between each monitor's checks, every gap of every monitor given.
function gapsBetweenChecks(ids: Array<string>): Array<number> {
  const gaps: Array<number> = [];

  for (const id of ids) {
    const starts: Array<number> = runsOf(id).map((run: CheckRun) => {
      return run.startAt;
    });

    for (let index: number = 1; index < starts.length; index++) {
      gaps.push(starts[index]! - starts[index - 1]!);
    }
  }

  return gaps;
}

let warnSpy: SpyInstance<typeof logger.warn>;

beforeEach(() => {
  jest.useFakeTimers({
    doNotFake: ["performance", "setImmediate", "nextTick", "queueMicrotask"],
  });
  jest.setSystemTime(START - 10 * SECOND_MS);

  resetProbeWorkerRunState();
  ServerBusy.reset();
  mockCapturedCronJobs.length = 0;
  server = new FakeServer();
  runs = [];
  runningById = new Map();
  peakRunningById = new Map();
  checkOf = new Map();
  onStep = null;

  jest.spyOn(API, "fetch").mockImplementation((async (options: {
    data?: JSONObject;
  }): Promise<unknown> => {
    return server.answer(options.data || {});
  }) as never);

  jest
    .spyOn(MonitorUtil, "probeMonitor")
    .mockImplementation(async (monitor: Monitor): Promise<void> => {
      const id: string = monitor.id!.toString();
      const run: CheckRun = {
        id: id,
        version: monitor.name || "",
        startAt: Date.now(),
        endAt: null,
      };

      runs.push(run);
      runningById.set(id, (runningById.get(id) || 0) + 1);
      peakRunningById.set(
        id,
        Math.max(peakRunningById.get(id) || 0, runningById.get(id)!),
      );

      try {
        await (checkOf.get(id) || takes(300))(monitor);
      } finally {
        runningById.set(id, runningById.get(id)! - 1);
        run.endAt = Date.now();
      }
    });

  // A black hole: nothing answers, and only the check's own deadline ends it.
  jest.spyOn(WebsiteRequest, "fetch").mockImplementation(() => {
    return new Promise<never>(() => {});
  });

  for (const level of ["debug", "info", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation(() => {
      return undefined as never;
    });
  }

  warnSpy = jest.spyOn(logger, "warn").mockImplementation(() => {
    return undefined as never;
  });
});

afterEach(async () => {
  onStep = null;
  checkOf = new Map();
  await advance(3 * MINUTE_MS);
  await whenMonitorChecksSettle();
  resetProbeWorkerRunState();
  jest.clearAllTimers();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("a monitor whose check runs past its interval", () => {
  test("a 1-minute monitor whose check takes four minutes: never two checks of it at once, and the next starts the moment one ends", async () => {
    const [dead] = server.add({ count: 1, prefix: 1 }) as [string];
    checkOf.set(dead, takes(243 * SECOND_MS));

    await runMinutes(10);

    // Handed out every minute, as the server does.
    expect(server.handOutsOf(dead)).toHaveLength(10);
    expect(peakRunningById.get(dead)).toBe(1);

    const deadRuns: Array<CheckRun> = runsOf(dead);

    // 0-243 s, 243-486 s, 486-729 s: back to back, not one an interval late.
    expect(deadRuns).toHaveLength(3);

    for (let index: number = 1; index < deadRuns.length; index++) {
      expect(
        deadRuns[index]!.startAt - deadRuns[index - 1]!.endAt!,
      ).toBeLessThanOrEqual(50);
    }

    /*
     * Every hand-out made while a check ran waited - minutes 1 to 4 during
     * the first, 5 to 8 during the second, 9 during the third - and only
     * the newest of each run ran: 3 + 3 superseded.
     */
    expect(getChecksDeferredForRunningCheck()).toBe(9);
    expect(getChecksSupersededWhileWaiting()).toBe(6);
  });

  test("the hand-out that waited carries the monitor as it is now: an edit made while a check ran is what is checked next", async () => {
    const [monitorId] = server.add({ count: 1, prefix: 2 }) as [string];
    checkOf.set(monitorId, takes(90 * SECOND_MS));

    await runMinutes(3, [
      {
        atMs: 30 * SECOND_MS,
        action: () => {
          server.edit(monitorId);
        },
      },
    ]);

    expect(
      runsOf(monitorId).map((run: CheckRun) => {
        return run.version;
      }),
    ).toEqual(["version 1", "version 2"]);
  });

  test("a monitor made due again while its check runs - switched back on - is checked once that check ends, not at its next hour", async () => {
    const [hourly] = server.add({
      count: 1,
      prefix: 3,
      monitoringInterval: "0 * * * *",
      everyMs: 60 * MINUTE_MS,
    }) as [string];
    checkOf.set(hourly, takes(90 * SECOND_MS));

    await runMinutes(4, [
      {
        atMs: 30 * SECOND_MS,
        action: () => {
          server.makeDueNow(hourly);
        },
      },
    ]);

    expect(server.handOutsOf(hourly)).toHaveLength(2);

    const hourlyRuns: Array<CheckRun> = runsOf(hourly);

    expect(hourlyRuns).toHaveLength(2);
    expect(peakRunningById.get(hourly)).toBe(1);
    expect(hourlyRuns[1]!.startAt - hourlyRuns[0]!.endAt!).toBeLessThanOrEqual(
      50,
    );
  });

  test("a hand-out that waits gives its slot back at once: the slots in use are the checks running", async () => {
    const dead: Array<string> = server.add({ count: 5, prefix: 4 });
    const healthy: Array<string> = server.add({ count: 10, prefix: 5 });

    for (const id of dead) {
      checkOf.set(id, takes(150 * SECOND_MS));
    }

    let mostSlotsInUse: number = 0;
    let slotsMatchedRunningChecks: boolean = true;

    onStep = (): void => {
      const running: number = Array.from(runningById.values()).reduce(
        (sum: number, count: number) => {
          return sum + count;
        },
        0,
      );
      const inUse: number = getMonitorCheckSlots().getInUse();

      mostSlotsInUse = Math.max(mostSlotsInUse, inUse);

      // A worker holds the room it asks with until the answer comes; none is out between steps.
      if (inUse !== running) {
        slotsMatchedRunningChecks = false;
      }
    };

    await runMinutes(6);

    expect(slotsMatchedRunningChecks).toBe(true);
    expect(mostSlotsInUse).toBeLessThanOrEqual(dead.length + healthy.length);

    for (const id of dead) {
      expect(peakRunningById.get(id)).toBe(1);
    }

    // The healthy monitors are checked every minute all the while.
    expect(gapsBetweenChecks(healthy).length).toBe(healthy.length * 5);

    for (const gap of gapsBetweenChecks(healthy)) {
      expect(gap).toBe(MINUTE_MS);
    }
  });

  test("a check that never ends: at the probe's deadline its slot passes to the hand-out that waited, so the monitor is not left unchecked", async () => {
    const [stuck] = server.add({ count: 1, prefix: 6 }) as [string];
    let isFirst: boolean = true;

    checkOf.set(stuck, async (): Promise<void> => {
      if (isFirst) {
        isFirst = false;
        await new Promise<never>(() => {});
      }
    });

    await runMinutes(7);

    const stuckRuns: Array<CheckRun> = runsOf(stuck);

    expect(stuckRuns.length).toBeGreaterThanOrEqual(2);
    // The second began at the first's deadline, 5 minutes after it began.
    expect(
      stuckRuns[1]!.startAt - stuckRuns[0]!.startAt,
    ).toBeGreaterThanOrEqual(300 * SECOND_MS);
    expect(stuckRuns[1]!.startAt - stuckRuns[0]!.startAt).toBeLessThan(
      301 * SECOND_MS,
    );
  });

  test("checks that end within their interval never wait: 30 monitors, each checked a minute apart", async () => {
    const ids: Array<string> = server.add({ count: 30, prefix: 7 });

    await runMinutes(8);

    expect(getChecksDeferredForRunningCheck()).toBe(0);

    for (const id of ids) {
      expect(runsOf(id)).toHaveLength(8);
    }

    for (const gap of gapsBetweenChecks(ids)) {
      expect(gap).toBe(MINUTE_MS);
    }
  });
});

describe("counted and said", () => {
  test("probe.monitor.check.overlap.count counts each hand-out that waited, and each superseded; a warning at most every ten minutes", async () => {
    const adds: Array<Record<string, unknown>> = [];

    jest.spyOn(Telemetry, "isMetricsEnabled").mockReturnValue(true);
    jest.spyOn(AppMetrics, "getProbeCheckOverlapCounter").mockReturnValue({
      add: (_value: number, attributes?: Record<string, unknown>): void => {
        adds.push(attributes || {});
      },
    } as unknown as ReturnType<typeof AppMetrics.getProbeCheckOverlapCounter>);
    jest.spyOn(AppMetrics, "getProbeCheckCounter").mockReturnValue({
      add: (): void => {},
    } as unknown as ReturnType<typeof AppMetrics.getProbeCheckCounter>);

    const [dead] = server.add({ count: 1, prefix: 8 }) as [string];
    checkOf.set(dead, takes(200 * SECOND_MS));

    await runMinutes(4);

    const outcomes: Array<unknown> = adds.map(
      (attributes: Record<string, unknown>) => {
        return attributes["outcome"];
      },
    );

    // Hand-outs at 1, 2 and 3 minutes waited; the second and third each superseded the one before.
    expect(
      outcomes.filter((outcome: unknown) => {
        return outcome === "deferred";
      }),
    ).toHaveLength(3);
    expect(
      outcomes.filter((outcome: unknown) => {
        return outcome === "superseded";
      }),
    ).toHaveLength(2);
    expect(adds[0]).toEqual({
      "monitor.type": MonitorType.Website,
      outcome: "deferred",
    });

    const warnings: Array<string> = warnSpy.mock.calls
      .map((call: Array<unknown>) => {
        return String(call[0]);
      })
      .filter((message: string) => {
        return message.includes("while its last check is still running");
      });

    expect(warnings).toHaveLength(1);
    expect(warnings[0]).toContain(dead);
  });
});

describe("synthetic monitors", () => {
  test("a synthetic check that runs past its interval: one at a time, its place in the lane handed on, and the room held for the hand-outs given back", async () => {
    const [synthetic] = server.add({
      count: 1,
      prefix: 9,
      monitorType: MonitorType.SyntheticMonitor,
    }) as [string];
    checkOf.set(synthetic, takes(150 * SECOND_MS));

    let mostHeld: number = 0;

    onStep = (): void => {
      mostHeld = Math.max(
        mostHeld,
        getSplitMonitorCheckSlots().getSyntheticHeld(),
      );
    };

    await runMinutes(6);

    expect(peakRunningById.get(synthetic)).toBe(1);
    // Between steps no ask is out, so what the lane holds is the check's own place.
    expect(mostHeld).toBe(1);

    const syntheticRuns: Array<CheckRun> = runsOf(synthetic);

    expect(syntheticRuns.length).toBeGreaterThanOrEqual(2);

    for (let index: number = 1; index < syntheticRuns.length; index++) {
      expect(
        syntheticRuns[index]!.startAt - syntheticRuns[index - 1]!.endAt!,
      ).toBeLessThanOrEqual(50);
    }

    checkOf = new Map();
    await advance(5 * MINUTE_MS);
    await whenMonitorChecksSettle();

    expect(getSplitMonitorCheckSlots().getSyntheticHeld()).toBe(0);
    expect(getMonitorsBeingChecked()).toEqual([]);
    expect(getMonitorsWaitingForTheirCheck()).toEqual([]);
  });
});

describe("the test seam", () => {
  test("resetProbeWorkerRunState forgets the checks running, those waiting, and the counts", async () => {
    const [dead] = server.add({ count: 1, prefix: 10 }) as [string];
    checkOf.set(dead, takes(150 * SECOND_MS));

    await runMinutes(2);

    expect(getMonitorsBeingChecked()).toEqual([dead]);
    expect(getMonitorsWaitingForTheirCheck()).toEqual([dead]);
    expect(getChecksDeferredForRunningCheck()).toBe(1);

    resetProbeWorkerRunState();

    expect(getMonitorsBeingChecked()).toEqual([]);
    expect(getMonitorsWaitingForTheirCheck()).toEqual([]);
    expect(getChecksDeferredForRunningCheck()).toBe(0);
    expect(getChecksSupersededWhileWaiting()).toBe(0);
  });
});

describe("20 unreachable 1-minute Website monitors on a 50-slot probe (the issue's acceptance)", () => {
  async function simulate(
    deadCheck: (monitor: Monitor) => Promise<void>,
  ): Promise<{
    mostDeadRunning: number;
    healthyGaps: Array<number>;
    dead: Array<string>;
  }> {
    const dead: Array<string> = server.add({ count: 20, prefix: 11 });
    const healthy: Array<string> = server.add({ count: 30, prefix: 12 });

    for (const id of dead) {
      checkOf.set(id, deadCheck);
    }

    let mostDeadRunning: number = 0;

    onStep = (): void => {
      let deadRunning: number = 0;

      for (const id of dead) {
        deadRunning += runningById.get(id) || 0;
      }

      mostDeadRunning = Math.max(mostDeadRunning, deadRunning);
    };

    await runMinutes(10);

    return {
      mostDeadRunning: mostDeadRunning,
      healthyGaps: gapsBetweenChecks(healthy),
      dead: dead,
    };
  }

  test("each check fits in 54 s of its minute: the dead ones hold at most 20 slots, are checked every minute, and the healthy ones keep a minute's cadence", async () => {
    const result: {
      mostDeadRunning: number;
      healthyGaps: Array<number>;
      dead: Array<string>;
    } = await simulate(deadWebsiteCheck);

    expect(result.mostDeadRunning).toBeLessThanOrEqual(20);
    expect(result.healthyGaps.length).toBe(30 * 9);

    for (const gap of result.healthyGaps) {
      expect(gap).toBeLessThanOrEqual(70 * SECOND_MS);
    }

    // No check ran past its minute, so none waited.
    expect(getChecksDeferredForRunningCheck()).toBe(0);

    for (const id of result.dead) {
      const deadRuns: Array<CheckRun> = runsOf(id);

      expect(deadRuns).toHaveLength(10);

      for (const run of deadRuns.slice(0, -1)) {
        expect(run.endAt! - run.startAt).toBe(54 * SECOND_MS);
      }
    }
  });

  test("even a check that ignores its budget - four minutes each - holds one slot per dead monitor, and the healthy ones keep their cadence", async () => {
    const result: {
      mostDeadRunning: number;
      healthyGaps: Array<number>;
      dead: Array<string>;
    } = await simulate(takes(243 * SECOND_MS));

    expect(result.mostDeadRunning).toBeLessThanOrEqual(20);

    for (const id of result.dead) {
      expect(peakRunningById.get(id)).toBe(1);
    }

    for (const gap of result.healthyGaps) {
      expect(gap).toBeLessThanOrEqual(70 * SECOND_MS);
    }
  });
});
