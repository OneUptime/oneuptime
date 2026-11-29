import ProbePendingWorkUtil, {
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
 *   3. the periodic safety fallback interval elapses (5 minutes by default,
 *      60 seconds for interactive features), or
 *   4. the hint expires (older/restarted server stops sending `pendingWork`).
 *
 * Backward compatible: if an older server omits `pendingWork` from `/alive`,
 * `shouldPoll` always returns `true`.
 */
export const DEFAULT_PENDING_WORK_FALLBACK_INTERVAL_MS: number = 5 * 60 * 1000;
export const INTERACTIVE_PENDING_WORK_FALLBACK_INTERVAL_MS: number = 60 * 1000;
export const PENDING_WORK_HINT_STALE_AFTER_MS: number = 3 * 60 * 1000;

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

  public static reset(): void {
    ProbePendingWorkGate.lastHints = null;
    ProbePendingWorkGate.lastHintsAtMs = 0;
    ProbePendingWorkGate.lastPolledAtMs.clear();
  }

  public static updateFromAliveResponse(
    responseData: unknown,
    nowMs: number = Date.now(),
  ): ProbePendingWorkFlags | null {
    const hints: ProbePendingWorkFlags | null =
      ProbePendingWorkUtil.extractFromAliveResponse(responseData);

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
    return ProbePendingWorkGate.lastHints;
  }

  public static getDefaultFallbackIntervalMs(
    feature: ProbePendingWorkFeature,
  ): number {
    return INTERACTIVE_FEATURES.has(feature)
      ? INTERACTIVE_PENDING_WORK_FALLBACK_INTERVAL_MS
      : DEFAULT_PENDING_WORK_FALLBACK_INTERVAL_MS;
  }

  public static shouldPoll(
    feature: ProbePendingWorkFeature,
    options?: ShouldPollOptions | undefined,
  ): boolean {
    if (options?.hasLocalWork) {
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

    const fallbackIntervalMs: number =
      options?.fallbackIntervalMs ??
      ProbePendingWorkGate.getDefaultFallbackIntervalMs(feature);

    return nowMs - lastPolledAt >= fallbackIntervalMs;
  }

  public static markPolled(
    feature: ProbePendingWorkFeature,
    nowMs: number = Date.now(),
  ): void {
    ProbePendingWorkGate.lastPolledAtMs.set(feature, nowMs);
  }
}
