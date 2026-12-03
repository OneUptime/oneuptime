process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";

import ProbePendingWorkGate, {
  DEFAULT_PENDING_WORK_FALLBACK_INTERVAL_MS,
  PENDING_WORK_FALLBACK_TOLERANCE_MS,
} from "../../Utils/ProbePendingWorkGate";
import {
  MAX_PROBE_PENDING_WORK_DUE_IN_MS,
  PROBE_PENDING_WORK_DUE_IN_FIELD,
  PROBE_PENDING_WORK_FIELD,
  ProbePendingWorkFeature,
} from "Common/Types/Probe/ProbePendingWork";
import ProbePendingWorkState, {
  ProbePendingWork,
} from "Common/Server/Utils/Probe/ProbePendingWorkState";
import {
  checkAliveAndReport,
  resetAliveCheckInProgress,
} from "../../Jobs/Alive";
import LocalCache from "Common/Server/Infrastructure/LocalCache";
import API from "Common/Utils/API";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * WHEN A PROBE POLLS PERIODIC WORK IT HAS BEEN TOLD IS NOT WAITING
 * (OneUptime issue #12300).
 *
 * The hints only say what the last poll found. The poll after a collection
 * finds nothing due, the hint turns false, and the probe used to wait for its
 * 5-minute fallback poll: a vCenter collected every 2 minutes was collected
 * every 5 or so, and a device polled every 2 minutes every 5 or 6. The server
 * now says when the feature's next work comes due, and the gate polls then.
 */

const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;

describe("ProbePendingWorkGate due times (#12300)", () => {
  beforeEach(() => {
    ProbePendingWorkGate.reset();
    resetAliveCheckInProgress();
  });

  afterEach(() => {
    jest.restoreAllMocks();
    ProbePendingWorkGate.reset();
  });

  function hintsWithDueIn(dueInMs: number | undefined): JSONObject {
    const response: JSONObject = {
      [PROBE_PENDING_WORK_FIELD]: { [ProbePendingWorkFeature.VMware]: false },
    };

    if (dueInMs !== undefined) {
      response[PROBE_PENDING_WORK_DUE_IN_FIELD] = {
        [ProbePendingWorkFeature.VMware]: dueInMs,
      };
    }

    return response;
  }

  test("polls once at the first tick on or after the due time, and not before", () => {
    const t0: number = 10_000_000;
    ProbePendingWorkGate.markPolled(ProbePendingWorkFeature.VMware, t0);
    ProbePendingWorkGate.updateFromAliveResponse(
      hintsWithDueIn(95 * SECOND),
      t0 + 5 * SECOND,
    );

    expect(
      ProbePendingWorkGate.getDueAtMs(ProbePendingWorkFeature.VMware),
    ).toBe(t0 + 100 * SECOND);

    for (const tick of [10, 20, 50, 90, 99.999]) {
      expect(
        ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.VMware, {
          nowMs: t0 + tick * SECOND,
        }),
      ).toBe(false);
    }

    expect(
      ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.VMware, {
        nowMs: t0 + 100 * SECOND,
      }),
    ).toBe(true);
    ProbePendingWorkGate.markPolled(
      ProbePendingWorkFeature.VMware,
      t0 + 100 * SECOND,
    );

    // That poll was the due time's: no more until the next answer says.
    expect(
      ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.VMware, {
        nowMs: t0 + 110 * SECOND,
      }),
    ).toBe(false);
  });

  test("a due time the last poll came after is not polled for again", () => {
    const t0: number = 20_000_000;
    ProbePendingWorkGate.updateFromAliveResponse(hintsWithDueIn(0), t0);
    ProbePendingWorkGate.markPolled(
      ProbePendingWorkFeature.VMware,
      t0 + SECOND,
    );

    expect(
      ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.VMware, {
        nowMs: t0 + 11 * SECOND,
      }),
    ).toBe(false);
  });

  test("a newer answer without a due time takes the old one away", () => {
    const t0: number = 30_000_000;
    ProbePendingWorkGate.markPolled(ProbePendingWorkFeature.VMware, t0);
    ProbePendingWorkGate.updateFromAliveResponse(
      hintsWithDueIn(30 * SECOND),
      t0,
    );
    ProbePendingWorkGate.updateFromAliveResponse(
      hintsWithDueIn(undefined),
      t0 + 10 * SECOND,
    );

    expect(
      ProbePendingWorkGate.getDueAtMs(ProbePendingWorkFeature.VMware),
    ).toBeUndefined();
    expect(
      ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.VMware, {
        nowMs: t0 + 40 * SECOND,
      }),
    ).toBe(false);

    // An answer from an older server, or with Redis down, holds nothing.
    ProbePendingWorkGate.updateFromAliveResponse(hintsWithDueIn(1), t0);
    ProbePendingWorkGate.updateFromAliveResponse({}, t0 + 10 * SECOND);
    expect(
      ProbePendingWorkGate.getDueAtMs(ProbePendingWorkFeature.VMware),
    ).toBeUndefined();
  });

  test("a due time past the fallback leaves the fallback poll in place", () => {
    const t0: number = 40_000_000;
    ProbePendingWorkGate.markPolled(ProbePendingWorkFeature.VMware, t0);

    for (let minute: number = 0; minute <= 2; minute++) {
      ProbePendingWorkGate.updateFromAliveResponse(
        hintsWithDueIn(55 * MINUTE - minute * MINUTE),
        t0 + minute * MINUTE,
      );
    }

    ProbePendingWorkGate.updateFromAliveResponse(
      hintsWithDueIn(50 * MINUTE),
      t0 + 4 * MINUTE + 30 * SECOND,
    );

    expect(
      ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.VMware, {
        nowMs: t0 + DEFAULT_PENDING_WORK_FALLBACK_INTERVAL_MS,
      }),
    ).toBe(true);
  });

  test("reads due times defensively: only known features, whole non-negative milliseconds, at most a day", () => {
    const t0: number = 50_000_000;
    ProbePendingWorkGate.updateFromAliveResponse(
      {
        [PROBE_PENDING_WORK_FIELD]: {
          [ProbePendingWorkFeature.VMware]: false,
          [ProbePendingWorkFeature.XcpNg]: false,
          [ProbePendingWorkFeature.StorageArray]: false,
        },
        [PROBE_PENDING_WORK_DUE_IN_FIELD]: {
          [ProbePendingWorkFeature.VMware]: -5000,
          [ProbePendingWorkFeature.XcpNg]: 1e12,
          [ProbePendingWorkFeature.StorageArray]: "soon",
          notAFeature: 10,
        },
      },
      t0,
    );

    expect(
      ProbePendingWorkGate.getDueAtMs(ProbePendingWorkFeature.VMware),
    ).toBe(t0);
    expect(ProbePendingWorkGate.getDueAtMs(ProbePendingWorkFeature.XcpNg)).toBe(
      t0 + MAX_PROBE_PENDING_WORK_DUE_IN_MS,
    );
    expect(
      ProbePendingWorkGate.getDueAtMs(ProbePendingWorkFeature.StorageArray),
    ).toBeUndefined();
  });

  test("a 1-minute job on a 5-minute fallback polls at the 5th tick when timers fire a little late", () => {
    const t0: number = 60_000_000;
    ProbePendingWorkGate.updateFromAliveResponse(hintsWithDueIn(undefined), t0);
    ProbePendingWorkGate.markPolled(
      ProbePendingWorkFeature.NetworkDevices,
      t0 + 3,
    );
    ProbePendingWorkGate.updateFromAliveResponse(
      {
        [PROBE_PENDING_WORK_FIELD]: {
          [ProbePendingWorkFeature.NetworkDevices]: false,
        },
      },
      t0 + 4 * MINUTE,
    );

    // The 4th tick is a tick early.
    expect(
      ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.NetworkDevices, {
        nowMs: t0 + 4 * MINUTE,
      }),
    ).toBe(false);
    // The 5th fires on time, 3 ms short of 5 minutes after the last poll.
    expect(
      ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.NetworkDevices, {
        nowMs: t0 + 5 * MINUTE,
      }),
    ).toBe(true);
    expect(PENDING_WORK_FALLBACK_TOLERANCE_MS).toBeLessThan(10 * SECOND);
  });

  test("the /alive job passes the due times on, counted on the probe's clock", async () => {
    LocalCache.setString(
      "PROBE",
      "PROBE_ID",
      "11111111-2222-3333-4444-555555555555",
    );

    jest.spyOn(API, "post").mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        {
          [PROBE_PENDING_WORK_FIELD]: {
            [ProbePendingWorkFeature.VMware]: false,
          },
          [PROBE_PENDING_WORK_DUE_IN_FIELD]: {
            [ProbePendingWorkFeature.VMware]: 42_000,
          },
        },
        {},
      ),
    );

    const before: number = Date.now();
    await checkAliveAndReport();
    const after: number = Date.now();

    const dueAt: number | undefined = ProbePendingWorkGate.getDueAtMs(
      ProbePendingWorkFeature.VMware,
    );
    expect(dueAt).toBeGreaterThanOrEqual(before + 42_000);
    expect(dueAt).toBeLessThanOrEqual(after + 42_000);
  });
});

/*
 * A probe and its server, minute after minute: the server claims as the
 * real claims do and keeps its hints as ProbePendingWorkHints does
 * (ProbePendingWorkState); the probe asks for /alive once a minute and runs
 * its jobs on their crons, through the gate.
 */

interface SimItem {
  id: string;
  intervalMs: number;
  dueAtMs: number;
  // How long one run of it takes on the probe.
  runMs: number;
  claimedAtMs: Array<number>;
  runningUntilMs: number;
}

class SimFeatureServer {
  public hash: Record<string, string> = {};
  public pollTimesMs: Array<number> = [];

  public constructor(
    public feature: ProbePendingWorkFeature,
    public items: Array<SimItem>,
    // The next due time a claim at `claimedAtMs` gives an item.
    private nextDueAt: (claimedAtMs: number, intervalMs: number) => number,
    private sendsDueTimes: boolean,
  ) {}

  public poll(nowMs: number): void {
    this.pollTimesMs.push(nowMs);

    // The items the probe is still running are passed over, as runningIds.
    const claimed: Array<SimItem> = this.items.filter((item: SimItem) => {
      return item.dueAtMs <= nowMs && item.runningUntilMs <= nowMs;
    });

    for (const item of claimed) {
      item.claimedAtMs.push(nowMs);
      item.dueAtMs = this.nextDueAt(nowMs, item.intervalMs);
      item.runningUntilMs = nowMs + item.runMs;
    }

    let nextDueAtMs: number | null = null;

    for (const item of this.items) {
      if (
        item.dueAtMs > nowMs &&
        (nextDueAtMs === null || item.dueAtMs < nextDueAtMs)
      ) {
        nextDueAtMs = item.dueAtMs;
      }
    }

    const fields: Array<string> = ProbePendingWorkState.getPollOutcomeFields({
      feature: this.feature,
      hasWork: claimed.length > 0,
      pollStartedAtMs: nowMs,
      nextDueAtMs: this.sendsDueTimes ? nextDueAtMs : null,
    });

    for (let i: number = 0; i < fields.length; i += 2) {
      this.hash[fields[i]!] = fields[i + 1]!;
    }
  }

  public isRunningAt(nowMs: number): boolean {
    return this.items.some((item: SimItem) => {
      return item.runningUntilMs > nowMs;
    });
  }
}

interface SimJob {
  server: SimFeatureServer;
  periodMs: number;
  offsetMs: number;
  // Whether the job tells the gate about the work it is running.
  reportsLocalWork: boolean;
}

function simulate(data: {
  jobs: Array<SimJob>;
  aliveOffsetMs: number;
  minutes: number;
}): void {
  interface SimEvent {
    atMs: number;
    run: () => void;
  }

  const events: Array<SimEvent> = [];
  const endMs: number = data.minutes * MINUTE;
  const start: number = 1_700_000_000_000;

  for (let at: number = data.aliveOffsetMs; at < endMs; at += MINUTE) {
    events.push({
      atMs: at,
      run: (): void => {
        const hash: Record<string, string> = {};

        for (const job of data.jobs) {
          Object.assign(hash, job.server.hash);
        }

        const pendingWork: ProbePendingWork | null =
          ProbePendingWorkState.read(hash);

        ProbePendingWorkGate.updateFromAliveResponse(
          pendingWork
            ? ProbePendingWorkState.toResponse(pendingWork, start + at)
            : {},
          start + at,
        );
      },
    });
  }

  for (const job of data.jobs) {
    for (let at: number = job.offsetMs; at < endMs; at += job.periodMs) {
      events.push({
        atMs: at,
        run: (): void => {
          const nowMs: number = start + at;

          if (
            !ProbePendingWorkGate.shouldPoll(job.server.feature, {
              nowMs,
              hasLocalWork:
                job.reportsLocalWork && job.server.isRunningAt(nowMs),
            })
          ) {
            return;
          }

          ProbePendingWorkGate.markPolled(job.server.feature, nowMs);
          // The claim reads the database a moment after the tick.
          job.server.poll(nowMs + 150);
        },
      });
    }
  }

  events.sort((a: SimEvent, b: SimEvent) => {
    return a.atMs - b.atMs;
  });

  for (const event of events) {
    event.run();
  }
}

function makeItem(data: {
  id: string;
  intervalMs: number;
  runMs?: number;
}): SimItem {
  return {
    id: data.id,
    intervalMs: data.intervalMs,
    dueAtMs: 0,
    runMs: data.runMs ?? 5 * SECOND,
    claimedAtMs: [],
    runningUntilMs: 0,
  };
}

function gapsOf(item: SimItem): Array<number> {
  const gaps: Array<number> = [];

  for (let i: number = 1; i < item.claimedAtMs.length; i++) {
    gaps.push(item.claimedAtMs[i]! - item.claimedAtMs[i - 1]!);
  }

  return gaps;
}

// A vCenter's next collection: an interval after its claim.
function collectionNextDueAt(claimedAtMs: number, intervalMs: number): number {
  return claimedAtMs + intervalMs;
}

// A device's next poll: half a minute before its claim, plus its interval.
function devicePollNextDueAt(claimedAtMs: number, intervalMs: number): number {
  return claimedAtMs - 30 * SECOND + intervalMs;
}

describe("an idle probe's periodic work, end to end through the hints (#12300)", () => {
  beforeEach(() => {
    ProbePendingWorkGate.reset();
  });

  afterEach(() => {
    ProbePendingWorkGate.reset();
  });

  test("a 2-minute vCenter is collected every 2 to 2.2 minutes, whatever the moments the probe's jobs run at", () => {
    const outOfBounds: Array<string> = [];

    for (const aliveOffsetSeconds of [0, 7, 25, 44]) {
      for (const vmwareOffsetSeconds of [0, 3, 9.5]) {
        ProbePendingWorkGate.reset();

        const vcenter: SimItem = makeItem({
          id: "vc",
          intervalMs: 2 * MINUTE,
        });

        simulate({
          jobs: [
            {
              server: new SimFeatureServer(
                ProbePendingWorkFeature.VMware,
                [vcenter],
                collectionNextDueAt,
                true,
              ),
              periodMs: 10 * SECOND,
              offsetMs: vmwareOffsetSeconds * SECOND,
              reportsLocalWork: true,
            },
          ],
          aliveOffsetMs: aliveOffsetSeconds * SECOND,
          minutes: 30,
        });

        const gaps: Array<number> = gapsOf(vcenter);
        expect(gaps.length).toBeGreaterThanOrEqual(13);

        for (const gap of gaps) {
          if (gap < 2 * MINUTE || gap > 2.2 * MINUTE) {
            outOfBounds.push(
              `alive at ${aliveOffsetSeconds}s, VMware at ${vmwareOffsetSeconds}s: ${gap / SECOND}s`,
            );
          }
        }
      }
    }

    expect(outOfBounds).toEqual([]);
  });

  test("without due times - an older server - the same vCenter waited for the 5-minute fallback", () => {
    const vcenter: SimItem = makeItem({ id: "vc", intervalMs: 2 * MINUTE });

    simulate({
      jobs: [
        {
          server: new SimFeatureServer(
            ProbePendingWorkFeature.VMware,
            [vcenter],
            collectionNextDueAt,
            false,
          ),
          periodMs: 10 * SECOND,
          offsetMs: 3 * SECOND,
          reportsLocalWork: true,
        },
      ],
      aliveOffsetMs: 25 * SECOND,
      minutes: 30,
    });

    expect(Math.max(...gapsOf(vcenter))).toBeGreaterThanOrEqual(5 * MINUTE);
  });

  test("a 2-minute device is polled every 2 minutes, on probes that fetch 30 s or more into the minute too", () => {
    for (const deviceOffsetSeconds of [0, 15, 29, 30, 40, 44.999]) {
      for (const aliveOffsetSeconds of [5, 25, 50]) {
        ProbePendingWorkGate.reset();

        const device: SimItem = makeItem({
          id: "device",
          intervalMs: 2 * MINUTE,
        });

        simulate({
          jobs: [
            {
              server: new SimFeatureServer(
                ProbePendingWorkFeature.NetworkDevices,
                [device],
                devicePollNextDueAt,
                true,
              ),
              periodMs: MINUTE,
              offsetMs: deviceOffsetSeconds * SECOND,
              reportsLocalWork: false,
            },
          ],
          aliveOffsetMs: aliveOffsetSeconds * SECOND,
          minutes: 30,
        });

        expect({
          deviceOffsetSeconds,
          aliveOffsetSeconds,
          gaps: gapsOf(device),
        }).toEqual({
          deviceOffsetSeconds,
          aliveOffsetSeconds,
          gaps: new Array(14).fill(2 * MINUTE),
        });
      }
    }
  });

  test("devices on 1, 3 and 5 minutes keep their intervals side by side", () => {
    const devices: Array<SimItem> = [1, 3, 5].map((minutes: number) => {
      return makeItem({ id: `d${minutes}`, intervalMs: minutes * MINUTE });
    });

    simulate({
      jobs: [
        {
          server: new SimFeatureServer(
            ProbePendingWorkFeature.NetworkDevices,
            devices,
            devicePollNextDueAt,
            true,
          ),
          periodMs: MINUTE,
          offsetMs: 40 * SECOND,
          reportsLocalWork: false,
        },
      ],
      aliveOffsetMs: 12 * SECOND,
      minutes: 31,
    });

    for (const device of devices) {
      for (const gap of gapsOf(device)) {
        expect({ id: device.id, gap }).toEqual({
          id: device.id,
          gap: device.intervalMs,
        });
      }
    }
  });

  test("a collection that runs past its interval is collected again at the tick after it ends", () => {
    const vcenter: SimItem = makeItem({
      id: "slow",
      intervalMs: 2 * MINUTE,
      runMs: 155 * SECOND,
    });

    simulate({
      jobs: [
        {
          server: new SimFeatureServer(
            ProbePendingWorkFeature.VMware,
            [vcenter],
            collectionNextDueAt,
            true,
          ),
          periodMs: 10 * SECOND,
          offsetMs: 3 * SECOND,
          reportsLocalWork: true,
        },
      ],
      aliveOffsetMs: 25 * SECOND,
      minutes: 30,
    });

    expect(gapsOf(vcenter).length).toBeGreaterThanOrEqual(10);

    for (const gap of gapsOf(vcenter)) {
      expect(gap).toBeGreaterThanOrEqual(155 * SECOND);
      expect(gap).toBeLessThanOrEqual(170 * SECOND);
    }
  });

  test("a probe with no work of a feature polls it only at the fallback", () => {
    const server: SimFeatureServer = new SimFeatureServer(
      ProbePendingWorkFeature.XcpNg,
      [],
      collectionNextDueAt,
      true,
    );

    simulate({
      jobs: [
        {
          server,
          periodMs: 10 * SECOND,
          offsetMs: SECOND,
          reportsLocalWork: true,
        },
      ],
      aliveOffsetMs: 30 * SECOND,
      minutes: 30,
    });

    /*
     * Until its first answer with hints, at 30 s, the probe polls at every
     * tick; from then on, once per 5 minutes and never in between.
     */
    const start: number = 1_700_000_000_000;
    const afterHints: Array<number> = server.pollTimesMs.filter(
      (atMs: number) => {
        return atMs > start + 30 * SECOND;
      },
    );

    expect(afterHints.length).toBe(5);

    for (let i: number = 1; i < afterHints.length; i++) {
      expect(afterHints[i]! - afterHints[i - 1]!).toBe(5 * MINUTE);
    }
  });
});
