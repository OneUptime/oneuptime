import ProbePendingWorkUtil, {
  ProbePendingWorkDueIn,
  ProbePendingWorkFeature,
  ProbePendingWorkFlags,
} from "Common/Types/Probe/ProbePendingWork";

/*
 * Probe-side pendingWork gate driven by optional hints in POST /alive (#11745).
 *
 * When the server reports `pendingWork[feature] === false`, idle probes skip
 * redundant 10s/1m/5m auxiliary polls until either:
 *   1. `/alive` flips the flag to `true`,
 *   2. the probe has active local work for that feature (must keep reporting),
 *      and once more when that work is done, for what came due meanwhile,
 *   3. the feature's next work comes due, when the server says when
 *      (`pendingWorkDueInMs`, #12300): a device's next poll, a vCenter's next
 *      collection - polled at the first tick on or after it,
 *   4. the periodic safety fallback interval elapses (5 minutes by default,
 *      60 seconds for interactive features), or
 *   5. the hint expires (older/restarted server stops sending `pendingWork`).
 *
 * Backward compatible: if an older server omits `pendingWork` from `/alive`,
 * `shouldPoll` always returns `true`.
 *
 * FRESH HINTS BETWEEN HEARTBEATS (#12300). `/alive` comes once a minute, so
 * work created from the dashboard - a Test Monitor, a ping, a connection
 * test - waited for it, and then for the feature's fallback poll. A server
 * that says how often (`pendingWorkRefreshInMs`) answers the same hints on
 * POST /probe/pending-work, from Redis alone, and the probe asks that
 * often (Jobs/PendingWorkRefresh): one request for every feature, not a
 * poll of each. A feature whose hint turns from "nothing" to "work" in any
 * answer has its job woken at once (setWaker), not at its next tick.
 */
export const DEFAULT_PENDING_WORK_FALLBACK_INTERVAL_MS: number = 5 * 60 * 1000;
export const INTERACTIVE_PENDING_WORK_FALLBACK_INTERVAL_MS: number = 60 * 1000;
export const PENDING_WORK_HINT_STALE_AFTER_MS: number = 3 * 60 * 1000;

/*
 * How early a fallback poll may come. Ticks of one cron are its interval
 * apart give or take the moments a timer fires late, so a 5-minute fallback
 * on a 1-minute job must count the 5th tick, at 4:59.998 after the last
 * poll, as due: missed, the poll came a whole tick later, and a 5-minute job
 * polled only every 10 minutes.
 */
export const PENDING_WORK_FALLBACK_TOLERANCE_MS: number = 2 * 1000;

const INTERACTIVE_FEATURES: ReadonlySet<ProbePendingWorkFeature> = new Set([
  ProbePendingWorkFeature.MonitorTests,
  ProbePendingWorkFeature.NetworkDeviceDiagnostics,
  ProbePendingWorkFeature.PacketCaptures,
]);

export interface ShouldPollOptions {
  hasLocalWork?: boolean | undefined;
  fallbackIntervalMs?: number | undefined;
  nowMs?: number | undefined;
}

export default class ProbePendingWorkGate {
  private static lastHints: ProbePendingWorkFlags | null = null;
  private static lastHintsAtMs: number = 0;
  private static lastPolledAtMs: Map<ProbePendingWorkFeature, number> =
    new Map();
  // When each feature's next work comes due, on this probe's clock.
  private static dueAtMs: Map<ProbePendingWorkFeature, number> = new Map();
  // The features that had local work at their last tick.
  private static hadLocalWork: Set<ProbePendingWorkFeature> = new Set();
  /*
   * How often to ask POST /probe/pending-work, as the last answer said; null
   * when it said nothing - a server without the route.
   */
  private static refreshInMs: number | null = null;
  private static lastRefreshAskedAtMs: number = 0;
  // What runs a feature's job now, when its hint turns to "work".
  private static wakers: Map<ProbePendingWorkFeature, () => void> = new Map();

  public static reset(): void {
    ProbePendingWorkGate.lastHints = null;
    ProbePendingWorkGate.lastHintsAtMs = 0;
    ProbePendingWorkGate.lastPolledAtMs.clear();
    ProbePendingWorkGate.dueAtMs.clear();
    ProbePendingWorkGate.hadLocalWork.clear();
    ProbePendingWorkGate.refreshInMs = null;
    ProbePendingWorkGate.lastRefreshAskedAtMs = 0;
    ProbePendingWorkGate.wakers.clear();
  }

  /*
   * The hints of an answer to POST /alive or POST /probe/pending-work: the
   * two answer alike.
   */
  public static updateFromAliveResponse(
    responseData: unknown,
    nowMs: number = Date.now(),
  ): ProbePendingWorkFlags | null {
    const hints: ProbePendingWorkFlags | null =
      ProbePendingWorkUtil.extractFromAliveResponse(responseData);
    const previousHints: ProbePendingWorkFlags | null =
      ProbePendingWorkGate.lastHints;

    // The latest answer says when each feature is due; none it leaves out is.
    ProbePendingWorkGate.dueAtMs.clear();
    ProbePendingWorkGate.refreshInMs =
      ProbePendingWorkUtil.extractRefreshInMsFromAliveResponse(responseData);

    if (hints === null) {
      /*
       * Older server or Redis unavailable: clear stale hints so probes fail
       * open and poll normally.
       */
      ProbePendingWorkGate.lastHints = null;
      ProbePendingWorkGate.lastHintsAtMs = 0;
      return null;
    }

    ProbePendingWorkGate.lastHints = { ...hints };
    ProbePendingWorkGate.lastHintsAtMs = nowMs;

    const dueIn: ProbePendingWorkDueIn | null =
      ProbePendingWorkUtil.extractDueInFromAliveResponse(responseData);

    if (dueIn) {
      for (const [feature, dueInMs] of Object.entries(dueIn)) {
        if (
          ProbePendingWorkUtil.isFeature(feature) &&
          typeof dueInMs === "number"
        ) {
          ProbePendingWorkGate.dueAtMs.set(feature, nowMs + dueInMs);
        }
      }
    }

    /*
     * A feature the last answer said had nothing, and this one says has
     * work: its job is skipping its ticks, so it is run now. One with no
     * hint before polled at every tick anyway.
     */
    if (previousHints) {
      for (const [feature, hasWork] of Object.entries(hints)) {
        if (
          hasWork === true &&
          ProbePendingWorkUtil.isFeature(feature) &&
          previousHints[feature] === false
        ) {
          ProbePendingWorkGate.wake(feature);
        }
      }
    }

    return ProbePendingWorkGate.lastHints;
  }

  /*
   * Runs `wake` when the feature's hint turns from "nothing" to "work": the
   * feature's job registers it, to be run now rather than at its next tick.
   */
  public static setWaker(
    feature: ProbePendingWorkFeature,
    wake: () => void,
  ): void {
    ProbePendingWorkGate.wakers.set(feature, wake);
  }

  private static wake(feature: ProbePendingWorkFeature): void {
    const wake: (() => void) | undefined =
      ProbePendingWorkGate.wakers.get(feature);

    if (!wake) {
      return;
    }

    try {
      wake();
    } catch {
      // A job that cannot be woken runs at its next tick.
    }
  }

  // How often the server says to ask POST /probe/pending-work, if it does.
  public static getRefreshInMs(): number | null {
    return ProbePendingWorkGate.refreshInMs;
  }

  /*
   * Whether to ask POST /probe/pending-work now: the server has the route,
   * the probe holds hints - without them it polls every feature at every
   * tick, and has nothing to refresh - and it last asked an interval ago.
   */
  public static shouldRefresh(nowMs: number = Date.now()): boolean {
    const refreshInMs: number | null = ProbePendingWorkGate.refreshInMs;

    if (refreshInMs === null || ProbePendingWorkGate.lastHints === null) {
      return false;
    }

    const sinceAskedMs: number =
      nowMs - ProbePendingWorkGate.lastRefreshAskedAtMs;

    return (
      sinceAskedMs < 0 ||
      sinceAskedMs >= refreshInMs - PENDING_WORK_FALLBACK_TOLERANCE_MS
    );
  }

  public static markRefreshAsked(nowMs: number = Date.now()): void {
    ProbePendingWorkGate.lastRefreshAskedAtMs = nowMs;
  }

  // The server has no such route after all: ask again once /alive says so.
  public static stopRefreshing(): void {
    ProbePendingWorkGate.refreshInMs = null;
  }

  public static getDefaultFallbackIntervalMs(
    feature: ProbePendingWorkFeature,
  ): number {
    return INTERACTIVE_FEATURES.has(feature)
      ? INTERACTIVE_PENDING_WORK_FALLBACK_INTERVAL_MS
      : DEFAULT_PENDING_WORK_FALLBACK_INTERVAL_MS;
  }

  // When the feature's next work comes due, on this probe's clock, if known.
  public static getDueAtMs(
    feature: ProbePendingWorkFeature,
  ): number | undefined {
    return ProbePendingWorkGate.dueAtMs.get(feature);
  }

  public static shouldPoll(
    feature: ProbePendingWorkFeature,
    options?: ShouldPollOptions | undefined,
  ): boolean {
    /*
     * Local work keeps the feature polling, and so does the tick after it
     * ends: a collection that ran past its interval is due again, and the
     * claim passed over it while it ran.
     */
    const hadLocalWork: boolean =
      ProbePendingWorkGate.hadLocalWork.has(feature);

    if (options?.hasLocalWork) {
      ProbePendingWorkGate.hadLocalWork.add(feature);
      return true;
    }

    ProbePendingWorkGate.hadLocalWork.delete(feature);

    if (hadLocalWork) {
      return true;
    }

    const nowMs: number = options?.nowMs ?? Date.now();
    const hints: ProbePendingWorkFlags | null = ProbePendingWorkGate.lastHints;

    if (!hints) {
      return true;
    }

    // Fail open if hints are stale or clock moved backward.
    if (
      nowMs < ProbePendingWorkGate.lastHintsAtMs ||
      nowMs - ProbePendingWorkGate.lastHintsAtMs >=
        PENDING_WORK_HINT_STALE_AFTER_MS
    ) {
      return true;
    }

    const featureHasWork: boolean | undefined = hints[feature];

    // Absent feature key or explicit true -> poll immediately.
    if (featureHasWork !== false) {
      return true;
    }

    const lastPolledAt: number | undefined =
      ProbePendingWorkGate.lastPolledAtMs.get(feature);

    if (lastPolledAt === undefined || nowMs < lastPolledAt) {
      return true;
    }

    /*
     * Its next work has come due since the last poll. A due time the last
     * poll came after was that poll's to claim: it is not polled for again.
     */
    const dueAt: number | undefined = ProbePendingWorkGate.dueAtMs.get(feature);

    if (dueAt !== undefined && dueAt <= nowMs && lastPolledAt < dueAt) {
      return true;
    }

    const fallbackIntervalMs: number =
      options?.fallbackIntervalMs ??
      ProbePendingWorkGate.getDefaultFallbackIntervalMs(feature);

    return (
      nowMs - lastPolledAt >=
      fallbackIntervalMs - PENDING_WORK_FALLBACK_TOLERANCE_MS
    );
  }

  public static markPolled(
    feature: ProbePendingWorkFeature,
    nowMs: number = Date.now(),
  ): void {
    ProbePendingWorkGate.lastPolledAtMs.set(feature, nowMs);
  }
}
