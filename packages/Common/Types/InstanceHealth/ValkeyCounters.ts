/*
 * VALKEY'S EVICTED KEYS AND REFUSED CONNECTIONS, LATELY (#12769).
 *
 * Valkey counts the keys it evicted (INFO evicted_keys) and the
 * connections it refused (rejected_connections) from its start, so one
 * burst of evictions a month ago left the card red, `npm run doctor`
 * exiting 1 and the Master Admin Alert failing until Valkey restarted.
 * OneUptime Health now speaks of what they grew by lately, as the
 * Enterprise check does:
 *
 *   - each reading of a Valkey is kept in that Valkey, a minute apart at
 *     most, for VALKEY_COUNTER_WINDOW_SECONDS (ValkeyCounterHistory, which
 *     the doctor and the job that tells the master admins read through);
 *   - what the counters grew by since the oldest of them is what Valkey
 *     did in the last half hour, give or take the minutes between two
 *     readings (advance);
 *   - with no earlier reading of this run of Valkey, a count on a Valkey
 *     up for less than VALKEY_COUNTER_RECENT_UPTIME_SECONDS is recent, and
 *     one on a Valkey up for longer cannot be placed, so it is not told
 *     (getRecent).
 *
 * Pure, with no Node or browser APIs.
 */

// How far back "lately" reaches: the last half hour.
export const VALKEY_COUNTER_WINDOW_SECONDS: number = 30 * 60;

/*
 * With no earlier reading of this run, a count on a Valkey up for less
 * than this is taken as recent.
 */
export const VALKEY_COUNTER_RECENT_UPTIME_SECONDS: number = 60 * 60;

// The least time between two readings kept, by Valkey's own uptime.
export const VALKEY_COUNTER_READING_SPACING_SECONDS: number = 60;

// The most readings kept: a window's worth, a minute apart, and the one now.
export const VALKEY_COUNTER_MAX_READINGS: number =
  Math.floor(
    VALKEY_COUNTER_WINDOW_SECONDS / VALKEY_COUNTER_READING_SPACING_SECONDS,
  ) + 1;

// One reading of a Valkey's counters, at its uptime then.
export interface ValkeyCounterReading {
  uptimeInSeconds: number;
  evictedKeys: number;
  rejectedConnections: number;
}

// The readings kept of one run of a Valkey, oldest first.
export interface ValkeyCounterHistory {
  // Valkey's run_id when they were read: another one is a restart.
  runId: string;
  readings: Array<ValkeyCounterReading>;
}

// What the counters grew by over the last `seconds`.
export interface ValkeyCounterWindow {
  seconds: number;
  evictedKeys: number;
  rejectedConnections: number;
}

// A count told as recent.
export interface ValkeyRecentCount {
  count: number;
  /*
   * Over how long: the window, or how long Valkey has run when that is
   * shorter. Null for a reader that says neither, whose count is the total.
   */
  seconds: number | null;
  // Since Valkey started.
  total: number;
}

const isCount: (value: unknown) => value is number = (
  value: unknown,
): value is number => {
  return typeof value === "number" && Number.isFinite(value) && value >= 0;
};

const parseReading: (value: unknown) => ValkeyCounterReading | null = (
  value: unknown,
): ValkeyCounterReading | null => {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const reading: Record<string, unknown> = value as Record<string, unknown>;

  if (
    !isCount(reading["uptimeInSeconds"]) ||
    !isCount(reading["evictedKeys"]) ||
    !isCount(reading["rejectedConnections"])
  ) {
    return null;
  }

  return {
    uptimeInSeconds: reading["uptimeInSeconds"],
    evictedKeys: reading["evictedKeys"],
    rejectedConnections: reading["rejectedConnections"],
  };
};

export default class ValkeyCountersUtil {
  // The history as stored (JSON), or null when there is none to trust.
  public static parseHistory(
    raw: string | null | undefined,
  ): ValkeyCounterHistory | null {
    if (!raw) {
      return null;
    }

    let parsed: unknown = null;

    try {
      parsed = JSON.parse(raw);
    } catch {
      return null;
    }

    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return null;
    }

    const stored: Record<string, unknown> = parsed as Record<string, unknown>;

    if (
      typeof stored["runId"] !== "string" ||
      !Array.isArray(stored["readings"])
    ) {
      return null;
    }

    const readings: Array<ValkeyCounterReading> = [];

    for (const value of stored["readings"] as Array<unknown>) {
      const reading: ValkeyCounterReading | null = parseReading(value);

      if (!reading) {
        return null;
      }

      readings.push(reading);
    }

    return { runId: stored["runId"], readings: readings };
  }

  /*
   * The reading now against those kept: what the counters grew by since
   * the oldest kept within VALKEY_COUNTER_WINDOW_SECONDS (null when none
   * is), and the history to keep. Readings of another run of Valkey - its
   * run_id changed, its uptime went back, or a counter went down (CONFIG
   * RESETSTAT) - are dropped, so a restart never reads as a spike.
   * `isChanged` says the history differs from the one handed in.
   */
  public static advance(data: {
    history: ValkeyCounterHistory | null;
    runId: string;
    now: ValkeyCounterReading;
  }): {
    window: ValkeyCounterWindow | null;
    history: ValkeyCounterHistory;
    isChanged: boolean;
  } {
    const now: ValkeyCounterReading = data.now;
    const kept: Array<ValkeyCounterReading> = data.history
      ? data.history.readings
      : [];
    const isSameRun: boolean = Boolean(
      data.history &&
        data.history.runId === data.runId &&
        kept.every((reading: ValkeyCounterReading): boolean => {
          return (
            reading.uptimeInSeconds <= now.uptimeInSeconds &&
            reading.evictedKeys <= now.evictedKeys &&
            reading.rejectedConnections <= now.rejectedConnections
          );
        }),
    );
    const inWindow: Array<ValkeyCounterReading> = (
      isSameRun ? kept : []
    ).filter((reading: ValkeyCounterReading): boolean => {
      return (
        now.uptimeInSeconds - reading.uptimeInSeconds <=
        VALKEY_COUNTER_WINDOW_SECONDS
      );
    });
    const oldest: ValkeyCounterReading | undefined = inWindow[0];
    const newest: ValkeyCounterReading | undefined =
      inWindow[inWindow.length - 1];
    const isWorthKeeping: boolean =
      !newest ||
      now.uptimeInSeconds - newest.uptimeInSeconds >=
        VALKEY_COUNTER_READING_SPACING_SECONDS;
    const readings: Array<ValkeyCounterReading> = (
      isWorthKeeping ? [...inWindow, now] : inWindow
    ).slice(-VALKEY_COUNTER_MAX_READINGS);

    return {
      window: oldest
        ? {
            seconds: now.uptimeInSeconds - oldest.uptimeInSeconds,
            evictedKeys: now.evictedKeys - oldest.evictedKeys,
            rejectedConnections:
              now.rejectedConnections - oldest.rejectedConnections,
          }
        : null,
      history: { runId: data.runId, readings: readings },
      isChanged:
        !isSameRun || isWorthKeeping || readings.length !== kept.length,
    };
  }

  /*
   * How much of a counter to tell as recent, and over how long; null when
   * nothing can be told:
   *
   *   - Valkey started within the window: all of it, since then;
   *   - a window read: what the counter grew by over it;
   *   - none, on a Valkey up for less than
   *     VALKEY_COUNTER_RECENT_UPTIME_SECONDS: all of it, since it started;
   *   - none, on a Valkey up for longer: null, as it cannot be placed;
   *   - no uptime said (an older reader, or an INFO without it): all of
   *     it, as before, with seconds null.
   */
  public static getRecent(data: {
    total: number | null | undefined;
    inWindow: number | null | undefined;
    windowSeconds: number | null | undefined;
    uptimeInSeconds: number | null | undefined;
  }): ValkeyRecentCount | null {
    if (!isCount(data.total)) {
      return null;
    }

    const total: number = Math.floor(data.total);
    const uptime: number | null =
      isCount(data.uptimeInSeconds) && data.uptimeInSeconds > 0
        ? data.uptimeInSeconds
        : null;

    if (uptime !== null && uptime <= VALKEY_COUNTER_WINDOW_SECONDS) {
      return { count: total, seconds: uptime, total: total };
    }

    if (isCount(data.inWindow) && isCount(data.windowSeconds)) {
      return {
        count: Math.min(Math.floor(data.inWindow), total),
        seconds: data.windowSeconds,
        total: total,
      };
    }

    if (uptime === null) {
      return { count: total, seconds: null, total: total };
    }

    return uptime < VALKEY_COUNTER_RECENT_UPTIME_SECONDS
      ? { count: total, seconds: uptime, total: total }
      : null;
  }

  /*
   * A count told as recent, in English, for the Master Admin Alert's
   * reason: "1240 keys were evicted in the last 30 minutes", or "42 keys
   * have been evicted" for a reader that says no uptime.
   */
  public static describe(data: {
    counted: ValkeyRecentCount;
    things: string;
    happened: string;
  }): string {
    if (data.counted.seconds === null) {
      return `${data.counted.count} ${data.things} have been ${data.happened}`;
    }

    const minutes: number = Math.max(1, Math.floor(data.counted.seconds / 60));

    return `${data.counted.count} ${data.things} were ${data.happened} in the last ${minutes} minute${minutes === 1 ? "" : "s"}`;
  }
}
