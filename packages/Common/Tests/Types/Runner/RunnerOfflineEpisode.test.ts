import { describe, expect, test } from "@jest/globals";
import { RUNNER_ALIVE_WINDOW_IN_MINUTES } from "../../../Types/Runner/RunnerLiveStatus";
import RunnerOfflineEpisodeUtil, {
  RUNNER_BACK_ONLINE_AFTER_IN_MINUTES,
  RUNNER_BACK_ONLINE_HEARTBEAT_WITHIN_IN_MINUTES,
  RUNNER_OFFLINE_NOTICE_LOOKBACK_IN_HOURS,
  RunnerOfflineEpisodeAction,
  RunnerOfflineEpisodeRead,
} from "../../../Types/Runner/RunnerOfflineEpisode";

/*
 * When a Runner's owners are told it went offline, and that it is back
 * (#12963): once for each time it is away, however often it drops out and
 * comes back meanwhile, never for OneUptime's own downtime, and never for a
 * Runner that never ran.
 */

const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

const minutesBefore: (date: Date, minutes: number) => Date = (
  date: Date,
  minutes: number,
): Date => {
  return new Date(date.getTime() - minutes * 60 * 1000);
};

const minutesAgo: (minutes: number) => Date = (minutes: number): Date => {
  return minutesBefore(NOW, minutes);
};

// The cutoff with no gap in what OneUptime received: the window ago.
const SILENT_BEFORE: Date = minutesAgo(RUNNER_ALIVE_WINDOW_IN_MINUTES);

const decide: (
  runner: RunnerOfflineEpisodeRead,
  options?: { canMarkOffline?: boolean; silentBefore?: Date },
) => RunnerOfflineEpisodeAction | null = (
  runner: RunnerOfflineEpisodeRead,
  options?: { canMarkOffline?: boolean; silentBefore?: Date },
): RunnerOfflineEpisodeAction | null => {
  return RunnerOfflineEpisodeUtil.decide(runner, {
    now: NOW,
    silentBefore: options?.silentBefore || SILENT_BEFORE,
    canMarkOffline: options?.canMarkOffline ?? true,
  });
};

describe("RunnerOfflineEpisodeUtil.decide", () => {
  describe("a Runner that is not marked offline", () => {
    test("goes offline once it has been silent for the alive window", () => {
      expect(decide({ lastAlive: minutesAgo(6) })).toBe(
        RunnerOfflineEpisodeAction.WentOffline,
      );
      expect(
        decide({ lastAlive: minutesAgo(RUNNER_ALIVE_WINDOW_IN_MINUTES) }),
      ).toBe(RunnerOfflineEpisodeAction.WentOffline);
    });

    test("is left alone while it heartbeats within the window", () => {
      expect(decide({ lastAlive: minutesAgo(1) })).toBeNull();
      expect(
        decide({ lastAlive: minutesAgo(RUNNER_ALIVE_WINDOW_IN_MINUTES - 1) }),
      ).toBeNull();
    });

    test("that never heartbeated is never offline: it is a setup step", () => {
      expect(decide({ lastAlive: null })).toBeNull();
      expect(decide({ lastAlive: undefined })).toBeNull();
      expect(decide({ isGlobalRunner: true, lastAlive: null })).toBeNull();
    });

    test("is not marked in the grace after OneUptime's own downtime", () => {
      expect(
        decide({ lastAlive: minutesAgo(30) }, { canMarkOffline: false }),
      ).toBeNull();
      expect(
        decide(
          { isGlobalRunner: true, lastAlive: minutesAgo(30) },
          { canMarkOffline: false },
        ),
      ).toBeNull();
    });

    /*
     * The time OneUptime was down or behind does not count against a
     * Runner: the receiving cutoff moves back by it.
     */
    test("is not offline when the silence fell in time OneUptime was not receiving", () => {
      expect(
        decide({ lastAlive: minutesAgo(8) }, { silentBefore: minutesAgo(10) }),
      ).toBeNull();
    });

    test("is not told of when it went silent before the lookback", () => {
      expect(
        decide({
          lastAlive: minutesAgo(
            RUNNER_OFFLINE_NOTICE_LOOKBACK_IN_HOURS * 60 + 1,
          ),
        }),
      ).toBeNull();
      expect(
        decide({
          lastAlive: minutesAgo(
            RUNNER_OFFLINE_NOTICE_LOOKBACK_IN_HOURS * 60 - 1,
          ),
        }),
      ).toBe(RunnerOfflineEpisodeAction.WentOffline);
    });

    test("a global Runner is marked however long it has been silent", () => {
      expect(
        decide({
          isGlobalRunner: true,
          lastAlive: minutesAgo(60 * 24 * 90),
        }),
      ).toBe(RunnerOfflineEpisodeAction.WentOffline);
    });

    test("reads dates sent as ISO strings, and not unreadable ones", () => {
      expect(decide({ lastAlive: minutesAgo(10).toISOString() })).toBe(
        RunnerOfflineEpisodeAction.WentOffline,
      );
      expect(decide({ lastAlive: "not-a-date" })).toBeNull();
    });
  });

  describe("a Runner marked offline", () => {
    test("that stays silent is left alone: its owners were told", () => {
      expect(
        decide({ lastAlive: minutesAgo(30), markedOfflineAt: minutesAgo(25) }),
      ).toBeNull();
    });

    test("that heartbeated since and is silent again is marked again, telling nobody", () => {
      expect(
        decide({ lastAlive: minutesAgo(6), markedOfflineAt: minutesAgo(9) }),
      ).toBe(RunnerOfflineEpisodeAction.StillOffline);
      expect(
        decide(
          { lastAlive: minutesAgo(6), markedOfflineAt: minutesAgo(9) },
          { canMarkOffline: false },
        ),
      ).toBeNull();
    });

    test("that heartbeats now is back once its mark is old enough", () => {
      expect(
        decide({
          lastAlive: minutesAgo(1),
          markedOfflineAt: minutesAgo(RUNNER_BACK_ONLINE_AFTER_IN_MINUTES),
        }),
      ).toBe(RunnerOfflineEpisodeAction.BackOnline);
      expect(
        decide({ lastAlive: minutesAgo(0), markedOfflineAt: minutesAgo(120) }),
      ).toBe(RunnerOfflineEpisodeAction.BackOnline);
    });

    test("that heartbeats now waits while its mark is new", () => {
      expect(
        decide({
          lastAlive: minutesAgo(1),
          markedOfflineAt: minutesAgo(RUNNER_BACK_ONLINE_AFTER_IN_MINUTES - 1),
        }),
      ).toBeNull();
    });

    test("whose last heartbeat is not recent enough to say it runs waits", () => {
      expect(
        decide({
          lastAlive: minutesAgo(RUNNER_BACK_ONLINE_HEARTBEAT_WITHIN_IN_MINUTES),
          markedOfflineAt: minutesAgo(60),
        }),
      ).toBeNull();
    });

    /*
     * A Runner coming back is told of even in the grace: the grace only
     * stops OneUptime calling Runners offline.
     */
    test("is back even in the grace after OneUptime's own downtime", () => {
      expect(
        decide(
          { lastAlive: minutesAgo(0), markedOfflineAt: minutesAgo(60) },
          { canMarkOffline: false },
        ),
      ).toBe(RunnerOfflineEpisodeAction.BackOnline);
    });
  });

  describe("the windows", () => {
    test("a mark outlasts the five minutes between two Outage Notification looks", () => {
      expect(RUNNER_BACK_ONLINE_AFTER_IN_MINUTES).toBeGreaterThan(5);
    });

    test("back online needs two heartbeats' worth of recent life", () => {
      expect(RUNNER_BACK_ONLINE_HEARTBEAT_WITHIN_IN_MINUTES).toBe(2);
      expect(RUNNER_BACK_ONLINE_HEARTBEAT_WITHIN_IN_MINUTES).toBeLessThan(
        RUNNER_ALIVE_WINDOW_IN_MINUTES,
      );
    });
  });
});

/*
 * Minute by minute, as Workers Runner:UpdateLiveStatus reads a Runner: what
 * its owners are told over a whole stretch of heartbeats.
 */
describe("what owners are told over time", () => {
  const START: Date = new Date("2026-12-04T08:00:00.000Z");

  type HeartbeatsAt = (minute: number) => boolean;

  const simulate: (options: {
    minutes: number;
    heartbeatsAt: HeartbeatsAt;
    isGlobalRunner?: boolean;
    canMarkOfflineAt?: (minute: number) => boolean;
  }) => Array<{
    minute: number;
    action: RunnerOfflineEpisodeAction;
  }> = (options: {
    minutes: number;
    heartbeatsAt: HeartbeatsAt;
    isGlobalRunner?: boolean;
    canMarkOfflineAt?: (minute: number) => boolean;
  }): Array<{ minute: number; action: RunnerOfflineEpisodeAction }> => {
    const actions: Array<{
      minute: number;
      action: RunnerOfflineEpisodeAction;
    }> = [];
    let lastAlive: Date | null = null;
    let markedOfflineAt: Date | null = null;

    for (let minute: number = 0; minute <= options.minutes; minute++) {
      const now: Date = new Date(START.getTime() + minute * 60 * 1000);

      // The Runner heartbeats half a minute before the look.
      if (options.heartbeatsAt(minute)) {
        lastAlive = new Date(now.getTime() - 30 * 1000);
      }

      const action: RunnerOfflineEpisodeAction | null =
        RunnerOfflineEpisodeUtil.decide(
          {
            isGlobalRunner: options.isGlobalRunner || false,
            lastAlive: lastAlive,
            markedOfflineAt: markedOfflineAt,
          },
          {
            now: now,
            silentBefore: minutesBefore(now, RUNNER_ALIVE_WINDOW_IN_MINUTES),
            canMarkOffline: options.canMarkOfflineAt
              ? options.canMarkOfflineAt(minute)
              : true,
          },
        );

      if (!action) {
        continue;
      }

      actions.push({ minute: minute, action: action });

      markedOfflineAt =
        action === RunnerOfflineEpisodeAction.BackOnline ? null : now;
    }

    return actions;
  };

  const told: (
    actions: Array<{ minute: number; action: RunnerOfflineEpisodeAction }>,
  ) => Array<RunnerOfflineEpisodeAction> = (
    actions: Array<{ minute: number; action: RunnerOfflineEpisodeAction }>,
  ): Array<RunnerOfflineEpisodeAction> => {
    return actions
      .map(
        (entry: {
          minute: number;
          action: RunnerOfflineEpisodeAction;
        }): RunnerOfflineEpisodeAction => {
          return entry.action;
        },
      )
      .filter((action: RunnerOfflineEpisodeAction): boolean => {
        return action !== RunnerOfflineEpisodeAction.StillOffline;
      });
  };

  test("a Runner that heartbeats throughout is never told of", () => {
    expect(
      simulate({
        minutes: 120,
        heartbeatsAt: (): boolean => {
          return true;
        },
      }),
    ).toEqual([]);
  });

  test("a Runner silent for five minutes is told of once, and back once", () => {
    const actions: Array<{
      minute: number;
      action: RunnerOfflineEpisodeAction;
    }> = simulate({
      minutes: 60,
      heartbeatsAt: (minute: number): boolean => {
        return minute < 10 || minute >= 17;
      },
    });

    expect(told(actions)).toEqual([
      RunnerOfflineEpisodeAction.WentOffline,
      RunnerOfflineEpisodeAction.BackOnline,
    ]);
    // Its last heartbeat was at 8:30: offline at the first look five minutes on.
    expect(actions[0]!.minute).toBe(14);
    // Back six minutes after it was found offline, heartbeating since 16:30.
    expect(actions[1]!.minute).toBe(20);
  });

  test("a Runner that keeps dropping out is told of once, and back once it stays back", () => {
    const actions: Array<{
      minute: number;
      action: RunnerOfflineEpisodeAction;
    }> = simulate({
      minutes: 120,
      heartbeatsAt: (minute: number): boolean => {
        // Heartbeats until minute 10; then up one minute in seven until 70.
        if (minute < 10 || minute >= 70) {
          return true;
        }

        return minute % 7 === 0;
      },
    });

    expect(told(actions)).toEqual([
      RunnerOfflineEpisodeAction.WentOffline,
      RunnerOfflineEpisodeAction.BackOnline,
    ]);
    expect(
      actions.filter(
        (entry: { minute: number; action: RunnerOfflineEpisodeAction }) => {
          return entry.action === RunnerOfflineEpisodeAction.StillOffline;
        },
      ).length,
    ).toBeGreaterThan(0);
    expect(actions[actions.length - 1]!.minute).toBeGreaterThanOrEqual(70);
  });

  test("a OneUptime restart shorter than the grace tells nobody", () => {
    /*
     * OneUptime is down from minute 10 to 18, so no heartbeat lands; after
     * it, the grace keeps it from marking anything for the alive window.
     */
    const heartbeatsAt: HeartbeatsAt = (minute: number): boolean => {
      return minute < 10 || minute >= 19;
    };

    expect(
      simulate({
        minutes: 60,
        heartbeatsAt: heartbeatsAt,
        canMarkOfflineAt: (minute: number): boolean => {
          return minute < 10 || minute >= 18 + RUNNER_ALIVE_WINDOW_IN_MINUTES;
        },
      }),
    ).toEqual([]);

    // Without the grace, the same restart would have told of every Runner.
    expect(told(simulate({ minutes: 60, heartbeatsAt: heartbeatsAt }))).toEqual(
      [
        RunnerOfflineEpisodeAction.WentOffline,
        RunnerOfflineEpisodeAction.BackOnline,
      ],
    );
  });

  test("a global Runner's mark lasts through at least one five-minute look", () => {
    const actions: Array<{
      minute: number;
      action: RunnerOfflineEpisodeAction;
    }> = simulate({
      minutes: 60,
      isGlobalRunner: true,
      heartbeatsAt: (minute: number): boolean => {
        // Stopped for six minutes.
        return minute < 10 || minute >= 16;
      },
    });

    expect(told(actions)).toEqual([
      RunnerOfflineEpisodeAction.WentOffline,
      RunnerOfflineEpisodeAction.BackOnline,
    ]);

    const markedAt: number = actions[0]!.minute;
    const clearedAt: number = actions[actions.length - 1]!.minute;

    expect(clearedAt - markedAt).toBeGreaterThan(5);
  });
});
