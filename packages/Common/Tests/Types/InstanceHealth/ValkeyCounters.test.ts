import { describe, expect, test } from "@jest/globals";
import ValkeyCountersUtil, {
  ValkeyCounterHistory,
  ValkeyCounterReading,
  ValkeyCounterWindow,
  VALKEY_COUNTER_MAX_READINGS,
  VALKEY_COUNTER_READING_SPACING_SECONDS,
  VALKEY_COUNTER_RECENT_UPTIME_SECONDS,
  VALKEY_COUNTER_WINDOW_SECONDS,
} from "../../../Types/InstanceHealth/ValkeyCounters";

/*
 * Valkey's evicted keys and refused connections, lately (#12769): what
 * the counters grew by over the last half hour, from the readings each
 * Valkey keeps, and the uptime rule when there is none.
 */

const MINUTE: number = 60;
const DAY: number = 24 * 60 * MINUTE;

const reading: (
  uptimeInSeconds: number,
  evictedKeys?: number,
  rejectedConnections?: number,
) => ValkeyCounterReading = (
  uptimeInSeconds: number,
  evictedKeys: number = 0,
  rejectedConnections: number = 0,
): ValkeyCounterReading => {
  return { uptimeInSeconds, evictedKeys, rejectedConnections };
};

/*
 * A Valkey read every `everyMinutes` from `fromUptime`, its counters as
 * `counters` says at each reading: the history and window the last one
 * leaves.
 */
const readEvery: (data: {
  fromUptime: number;
  everyMinutes: number;
  times: number;
  counters: (uptime: number) => { evicted: number; rejected: number };
  runId?: string;
}) => {
  history: ValkeyCounterHistory | null;
  window: ValkeyCounterWindow | null;
} = (data: {
  fromUptime: number;
  everyMinutes: number;
  times: number;
  counters: (uptime: number) => { evicted: number; rejected: number };
  runId?: string;
}): {
  history: ValkeyCounterHistory | null;
  window: ValkeyCounterWindow | null;
} => {
  let history: ValkeyCounterHistory | null = null;
  let window: ValkeyCounterWindow | null = null;

  for (let i: number = 0; i < data.times; i++) {
    const uptime: number = data.fromUptime + i * data.everyMinutes * MINUTE;
    const counters: { evicted: number; rejected: number } =
      data.counters(uptime);
    const advanced: ReturnType<typeof ValkeyCountersUtil.advance> =
      ValkeyCountersUtil.advance({
        history: history,
        runId: data.runId || "run-1",
        now: reading(uptime, counters.evicted, counters.rejected),
      });

    history = advanced.history;
    window = advanced.window;
  }

  return { history, window };
};

describe("the readings a Valkey keeps of its counters", () => {
  test("the lines: the last half hour, a reading a minute apart at most, an hour's uptime as recent", () => {
    expect(VALKEY_COUNTER_WINDOW_SECONDS).toBe(30 * MINUTE);
    expect(VALKEY_COUNTER_READING_SPACING_SECONDS).toBe(MINUTE);
    expect(VALKEY_COUNTER_RECENT_UPTIME_SECONDS).toBe(60 * MINUTE);
    expect(VALKEY_COUNTER_MAX_READINGS).toBe(31);
  });

  test("the first reading has nothing to measure from, and is kept", () => {
    const advanced: ReturnType<typeof ValkeyCountersUtil.advance> =
      ValkeyCountersUtil.advance({
        history: null,
        runId: "run-1",
        now: reading(DAY, 40, 2),
      });

    expect(advanced.window).toBe(null);
    expect(advanced.history).toEqual({
      runId: "run-1",
      readings: [reading(DAY, 40, 2)],
    });
    expect(advanced.isChanged).toBe(true);
  });

  test("what the counters grew by since the oldest reading of the last half hour", () => {
    const evictedUntil: number = DAY + 20 * MINUTE;
    const read: {
      history: ValkeyCounterHistory | null;
      window: ValkeyCounterWindow | null;
    } = readEvery({
      fromUptime: DAY,
      everyMinutes: 5,
      times: 9,
      // 10 keys evicted a minute until DAY + 20 minutes, none since.
      counters: (uptime: number) => {
        return {
          evicted:
            1000 +
            10 *
              Math.floor(Math.min(uptime - DAY, evictedUntil - DAY) / MINUTE),
          rejected: 7,
        };
      },
    });

    // Read at DAY + 40 minutes: the oldest kept is DAY + 10 minutes.
    expect(read.window).toEqual({
      seconds: 30 * MINUTE,
      evictedKeys: 100,
      rejectedConnections: 0,
    });
    expect(
      read.history!.readings.map((kept: ValkeyCounterReading): number => {
        return (kept.uptimeInSeconds - DAY) / MINUTE;
      }),
    ).toEqual([10, 15, 20, 25, 30, 35, 40]);
  });

  test("half an hour after the counters stop, nothing grew in the window", () => {
    const evictedUntil: number = DAY + 20 * MINUTE;
    const counters: (uptime: number) => {
      evicted: number;
      rejected: number;
    } = (uptime: number) => {
      return {
        evicted: 10 * Math.floor(Math.min(uptime, evictedUntil) / MINUTE),
        rejected: 0,
      };
    };

    // Read at DAY + 50 minutes: 30 minutes after the last eviction.
    expect(
      readEvery({ fromUptime: DAY, everyMinutes: 5, times: 11, counters })
        .window,
    ).toEqual({ seconds: 30 * MINUTE, evictedKeys: 0, rejectedConnections: 0 });

    // At DAY + 45 minutes, 25 minutes after: they are still in it.
    expect(
      readEvery({ fromUptime: DAY, everyMinutes: 5, times: 10, counters })
        .window!.evictedKeys,
    ).toBe(50);
  });

  test("a reading within a minute of the last kept is measured, not kept", () => {
    const first: ReturnType<typeof ValkeyCountersUtil.advance> =
      ValkeyCountersUtil.advance({
        history: null,
        runId: "run-1",
        now: reading(DAY, 0, 0),
      });
    const soon: ReturnType<typeof ValkeyCountersUtil.advance> =
      ValkeyCountersUtil.advance({
        history: first.history,
        runId: "run-1",
        now: reading(DAY + 20, 3, 0),
      });

    expect(soon.window).toEqual({
      seconds: 20,
      evictedKeys: 3,
      rejectedConnections: 0,
    });
    expect(soon.history).toEqual(first.history);
    expect(soon.isChanged).toBe(false);

    const later: ReturnType<typeof ValkeyCountersUtil.advance> =
      ValkeyCountersUtil.advance({
        history: first.history,
        runId: "run-1",
        now: reading(DAY + MINUTE, 3, 0),
      });

    expect(later.history.readings).toHaveLength(2);
    expect(later.isChanged).toBe(true);
  });

  test("readings older than the window are dropped, so a Valkey read seldom has no window", () => {
    const first: ReturnType<typeof ValkeyCountersUtil.advance> =
      ValkeyCountersUtil.advance({
        history: null,
        runId: "run-1",
        now: reading(DAY, 5, 0),
      });
    const hourLater: ReturnType<typeof ValkeyCountersUtil.advance> =
      ValkeyCountersUtil.advance({
        history: first.history,
        runId: "run-1",
        now: reading(DAY + 60 * MINUTE, 9, 0),
      });

    expect(hourLater.window).toBe(null);
    expect(hourLater.history.readings).toEqual([
      reading(DAY + 60 * MINUTE, 9, 0),
    ]);
  });

  test("a restart drops the readings of the run before: another run_id, an uptime gone back, or a counter gone down", () => {
    const before: ValkeyCounterHistory = {
      runId: "run-1",
      readings: [reading(DAY, 500, 20)],
    };

    // An append-only file kept the readings; the run_id says it restarted.
    const otherRun: ReturnType<typeof ValkeyCountersUtil.advance> =
      ValkeyCountersUtil.advance({
        history: before,
        runId: "run-2",
        now: reading(DAY + 10 * MINUTE, 600, 30),
      });

    expect(otherRun.window).toBe(null);
    expect(otherRun.history).toEqual({
      runId: "run-2",
      readings: [reading(DAY + 10 * MINUTE, 600, 30)],
    });
    expect(otherRun.isChanged).toBe(true);

    // No run_id read: its uptime went back.
    expect(
      ValkeyCountersUtil.advance({
        history: { runId: "", readings: [reading(DAY, 500, 20)] },
        runId: "",
        now: reading(5 * MINUTE, 600, 30),
      }).window,
    ).toBe(null);

    // CONFIG RESETSTAT: a counter went down.
    expect(
      ValkeyCountersUtil.advance({
        history: before,
        runId: "run-1",
        now: reading(DAY + 5 * MINUTE, 3, 20),
      }).window,
    ).toBe(null);
  });

  test("at most a window's worth of readings is kept", () => {
    const read: {
      history: ValkeyCounterHistory | null;
      window: ValkeyCounterWindow | null;
    } = readEvery({
      fromUptime: DAY,
      everyMinutes: 1,
      times: 120,
      counters: () => {
        return { evicted: 0, rejected: 0 };
      },
    });

    expect(read.history!.readings).toHaveLength(VALKEY_COUNTER_MAX_READINGS);
    expect(read.window!.seconds).toBe(30 * MINUTE);
  });

  test("the history as stored reads back, and anything else reads as none", () => {
    const history: ValkeyCounterHistory = {
      runId: "run-1",
      readings: [reading(DAY, 1, 2), reading(DAY + MINUTE, 3, 4)],
    };

    expect(ValkeyCountersUtil.parseHistory(JSON.stringify(history))).toEqual(
      history,
    );

    for (const raw of [
      null,
      undefined,
      "",
      "not json",
      "[]",
      JSON.stringify({ readings: [] }),
      JSON.stringify({ runId: "run-1", readings: [{ uptimeInSeconds: 1 }] }),
      JSON.stringify({
        runId: "run-1",
        readings: [
          { uptimeInSeconds: -1, evictedKeys: 0, rejectedConnections: 0 },
        ],
      }),
    ]) {
      expect(ValkeyCountersUtil.parseHistory(raw)).toBe(null);
    }
  });
});

describe("what is told as recent", () => {
  test("a window read: what the counter grew by over it", () => {
    expect(
      ValkeyCountersUtil.getRecent({
        total: 8410,
        inWindow: 1240,
        windowSeconds: 30 * MINUTE,
        uptimeInSeconds: 40 * DAY,
      }),
    ).toEqual({ count: 1240, seconds: 30 * MINUTE, total: 8410 });

    // Nothing grew: nothing to tell, however many since it started.
    expect(
      ValkeyCountersUtil.getRecent({
        total: 8410,
        inWindow: 0,
        windowSeconds: 30 * MINUTE,
        uptimeInSeconds: 40 * DAY,
      }),
    ).toEqual({ count: 0, seconds: 30 * MINUTE, total: 8410 });
  });

  test("a Valkey that started within the window: all of its count, since then", () => {
    expect(
      ValkeyCountersUtil.getRecent({
        total: 300,
        inWindow: 20,
        windowSeconds: 5 * MINUTE,
        uptimeInSeconds: 25 * MINUTE,
      }),
    ).toEqual({ count: 300, seconds: 25 * MINUTE, total: 300 });
  });

  test("no window: a count on a Valkey up for less than an hour is recent, and one up longer cannot be placed", () => {
    expect(
      ValkeyCountersUtil.getRecent({
        total: 42,
        inWindow: null,
        windowSeconds: null,
        uptimeInSeconds: 50 * MINUTE,
      }),
    ).toEqual({ count: 42, seconds: 50 * MINUTE, total: 42 });

    expect(
      ValkeyCountersUtil.getRecent({
        total: 42,
        inWindow: null,
        windowSeconds: null,
        uptimeInSeconds: 60 * MINUTE,
      }),
    ).toBe(null);
  });

  test("a reader that says no uptime: the total, as before", () => {
    expect(
      ValkeyCountersUtil.getRecent({
        total: 42,
        inWindow: undefined,
        windowSeconds: undefined,
        uptimeInSeconds: undefined,
      }),
    ).toEqual({ count: 42, seconds: null, total: 42 });

    // INFO with no uptime_in_seconds reads as 0.
    expect(
      ValkeyCountersUtil.getRecent({
        total: 42,
        inWindow: null,
        windowSeconds: null,
        uptimeInSeconds: 0,
      }),
    ).toEqual({ count: 42, seconds: null, total: 42 });
  });

  test("no count read: nothing", () => {
    expect(
      ValkeyCountersUtil.getRecent({
        total: null,
        inWindow: 3,
        windowSeconds: 30 * MINUTE,
        uptimeInSeconds: DAY,
      }),
    ).toBe(null);
  });
});
