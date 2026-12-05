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
 *
 * A FEATURE WHOSE OWN ANSWERS SAY WHAT THEY LEFT (#12311). The answer to a
 * probe's ask for monitors says, when the claim handed out every monitor
 * that was due, when the next one comes due (Types/Probe/ProbeMonitorsDue),
 * and noteAnswer keeps it: while the hint says no monitor is waiting, the
 * probe's workers ask when it comes, or at the fallback poll, and the
 * workers whose moments come before it do not ask. An answer that does not
 * say - a full batch, a failed or busy ask, an older server - keeps every
 * worker asking, as without hints. A due time is kept until a poll at or
 * after it is made, and of two kept at once, the sooner: the answers to
 * asks made at the same moment - two workers, two replicas - can each miss
 * the next runs of the monitors the other's claim was moving, which the
 * other answer has.
 *
 * A JOB WOKEN WHEN ITS WORK COMES DUE (#12511). A due time is polled at the
 * first tick on or after it, so a job that ticks every five minutes - Data
 * Security's scans, Data Observability's collections, as often as they
 * polled before hints - gained nothing from one: a scan due a minute after
 * a tick waited four more. A job that says so when it sets its waker
 * (`whenDue`) is also woken at the due time the latest hints give, while
 * they say nothing is waiting: one timer per feature, set again at each
 * answer. Without hints it ticks as it always did.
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

/*
 * How long after its due time a job woken when due is run: a timer may fire
 * a moment before the clock its due time was set on reaches it, and the
 * tick must find the due time come (shouldPoll).
 */
export const DUE_WAKE_MARGIN_MS: number = 1000;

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
  // The features whose job is also woken when their work comes due (#12511).
  private static wakesWhenDue: Set<ProbePendingWorkFeature> = new Set();
  private static dueWakeTimers: Map<
    ProbePendingWorkFeature,
    ReturnType<typeof setTimeout>
  > = new Map();
  /*
   * Per feature whose answers say what they left (noteAnswer): whether the
   * last one left work waiting, and the soonest due time its answers gave
   * that no poll has been made at or after yet, on this probe's clock.
   */
  private static answerLeftWork: Map<ProbePendingWorkFeature, boolean> =
    new Map();
  private static answerDueAtMs: Map<ProbePendingWorkFeature, number> =
    new Map();

  public static reset(): void {
    ProbePendingWorkGate.lastHints = null;
    ProbePendingWorkGate.lastHintsAtMs = 0;
    ProbePendingWorkGate.lastPolledAtMs.clear();
    ProbePendingWorkGate.dueAtMs.clear();
    ProbePendingWorkGate.hadLocalWork.clear();
    ProbePendingWorkGate.refreshInMs = null;
    ProbePendingWorkGate.lastRefreshAskedAtMs = 0;
    ProbePendingWorkGate.wakers.clear();
    ProbePendingWorkGate.clearDueWakes();
    ProbePendingWorkGate.wakesWhenDue.clear();
    ProbePendingWorkGate.answerLeftWork.clear();
    ProbePendingWorkGate.answerDueAtMs.clear();
  }

  /*
   * What the answer to one of the feature's own polls said of the work it
   * left (#12311), for a poll sent at `askedAtMs`:
   *
   *   - `dueInMs` undefined: it did not say it handed out everything that
   *     was due - a full batch, a failed or busy ask, an older server - so
   *     work may be waiting, and the feature polls at every tick;
   *   - null: it handed out everything due, and nothing comes due;
   *   - a number: it handed out everything due, and the next work comes due
   *     that many milliseconds on. Counted from when the poll was sent, not
   *     from when its answer came, so the due time is never later than the
   *     server meant: at most early by the time the ask took to reach it.
   *
   * A due time an earlier answer gave that no poll has been made at or
   * after since is kept if it is the sooner: the claim behind an answer can
   * miss the monitors another claim of the probe was moving at that moment,
   * and the answer to that claim has them.
   */
  public static noteAnswer(
    feature: ProbePendingWorkFeature,
    data: { askedAtMs: number; dueInMs: number | null | undefined },
  ): void {
    if (data.dueInMs === undefined) {
      ProbePendingWorkGate.answerLeftWork.set(feature, true);
      return;
    }

    ProbePendingWorkGate.answerLeftWork.set(feature, false);

    if (data.dueInMs === null || !Number.isFinite(data.dueInMs)) {
      return;
    }

    const dueAtMs: number = data.askedAtMs + Math.max(0, data.dueInMs);
    const keptDueAtMs: number | undefined =
      ProbePendingWorkGate.answerDueAtMs.get(feature);

    ProbePendingWorkGate.answerDueAtMs.set(
      feature,
      keptDueAtMs === undefined ? dueAtMs : Math.min(keptDueAtMs, dueAtMs),
    );
  }

  // When the feature's answers say its next work comes due, if they do.
  public static getAnswerDueAtMs(
    feature: ProbePendingWorkFeature,
  ): number | undefined {
    return ProbePendingWorkGate.answerDueAtMs.get(feature);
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
      ProbePendingWorkGate.clearDueWakes();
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

    ProbePendingWorkGate.armDueWakes(nowMs);

    return ProbePendingWorkGate.lastHints;
  }

  /*
   * For each feature woken when due: a timer at the due time these hints
   * give, while they say nothing is waiting, in place of the one an earlier
   * answer set. Its tick, run then, polls: the due time has come since the
   * last poll (shouldPoll). A due time past the fallback poll is left to a
   * later answer, which comes before it.
   */
  private static armDueWakes(nowMs: number): void {
    for (const feature of ProbePendingWorkGate.wakesWhenDue) {
      ProbePendingWorkGate.clearDueWake(feature);

      const dueAtMs: number | undefined =
        ProbePendingWorkGate.dueAtMs.get(feature);

      if (
        ProbePendingWorkGate.lastHints?.[feature] !== false ||
        dueAtMs === undefined
      ) {
        continue;
      }

      const delayMs: number = Math.max(0, dueAtMs - nowMs) + DUE_WAKE_MARGIN_MS;

      if (
        delayMs > ProbePendingWorkGate.getDefaultFallbackIntervalMs(feature)
      ) {
        continue;
      }

      const timer: ReturnType<typeof setTimeout> = setTimeout((): void => {
        ProbePendingWorkGate.dueWakeTimers.delete(feature);
        ProbePendingWorkGate.wake(feature);
      }, delayMs);

      // A probe shutting down does not wait for its next due time.
      timer.unref?.();

      ProbePendingWorkGate.dueWakeTimers.set(feature, timer);
    }
  }

  private static clearDueWake(feature: ProbePendingWorkFeature): void {
    const timer: ReturnType<typeof setTimeout> | undefined =
      ProbePendingWorkGate.dueWakeTimers.get(feature);

    if (timer !== undefined) {
      clearTimeout(timer);
      ProbePendingWorkGate.dueWakeTimers.delete(feature);
    }
  }

  private static clearDueWakes(): void {
    for (const feature of [...ProbePendingWorkGate.dueWakeTimers.keys()]) {
      ProbePendingWorkGate.clearDueWake(feature);
    }
  }

  // Whether a timer will wake the feature's job when its work comes due.
  public static isDueWakeArmed(feature: ProbePendingWorkFeature): boolean {
    return ProbePendingWorkGate.dueWakeTimers.has(feature);
  }

  /*
   * Runs `wake` when the feature's hint turns from "nothing" to "work": the
   * feature's job registers it, to be run now rather than at its next tick.
   * With `whenDue`, also when the feature's next work comes due, as the
   * hints say (#12511): for a job that ticks less often than its work
   * comes due.
   */
  public static setWaker(
    feature: ProbePendingWorkFeature,
    wake: () => void,
    options?: { whenDue?: boolean | undefined } | undefined,
  ): void {
    ProbePendingWorkGate.wakers.set(feature, wake);

    if (options?.whenDue) {
      ProbePendingWorkGate.wakesWhenDue.add(feature);
      return;
    }

    ProbePendingWorkGate.wakesWhenDue.delete(feature);
    ProbePendingWorkGate.clearDueWake(feature);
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

    // The last answer to a poll of its own did not say it left nothing.
    if (ProbePendingWorkGate.answerLeftWork.get(feature) === true) {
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

    // The due time an answer of its own gave has come (markPolled clears it).
    const answerDueAt: number | undefined =
      ProbePendingWorkGate.answerDueAtMs.get(feature);

    if (answerDueAt !== undefined && answerDueAt <= nowMs) {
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

    /*
     * A due time an answer gave is this poll's to claim once it has come:
     * the poll's own answer says when the next work comes due.
     */
    const answerDueAt: number | undefined =
      ProbePendingWorkGate.answerDueAtMs.get(feature);

    if (answerDueAt !== undefined && answerDueAt <= nowMs) {
      ProbePendingWorkGate.answerDueAtMs.delete(feature);
    }
  }
}
