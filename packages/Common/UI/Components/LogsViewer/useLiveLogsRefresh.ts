import useVisibilityAwareInterval from "../../Hooks/useVisibilityAwareInterval";

export interface LiveLogsRefreshOptions {
  /** Whether the user has switched live mode on. */
  isLive: boolean;
  /**
   * Whether the current view can be refreshed in place. Live tailing only
   * makes sense on the first page sorted newest-first — on page 3, or sorted
   * by severity, "the newest logs" is not what the viewer is showing.
   */
  isEligible: boolean;
  /** How often to poll while live mode is on. */
  intervalInMs: number;
  /** Pull the newest page of logs. */
  refreshLogs: () => void | Promise<void>;
  /**
   * Re-run the histogram query. The chart is driven by its own aggregation
   * request rather than by the rows in the table, so it goes stale unless it
   * is refreshed on the same beat as the list.
   */
  refreshHistogram: () => void | Promise<void>;
  /** Optional symmetric jitter ratio override (defaults to ±10%). */
  jitterRatio?: number | undefined;
  /** Optional RNG override for deterministic tests. */
  random?: (() => number) | undefined;
}

export type UseLiveLogsRefreshFunction = (
  options: LiveLogsRefreshOptions,
) => void;

const isPromiseLike: (value: unknown) => value is PromiseLike<unknown> = (
  value: unknown,
): value is PromiseLike<unknown> => {
  return (
    value !== null &&
    (typeof value === "object" || typeof value === "function") &&
    typeof (value as PromiseLike<unknown>).then === "function"
  );
};

/**
 * Drives the polling loop behind the log viewer's live mode.
 *
 * Every tick refreshes the log list *and* the histogram together. That
 * pairing is the point of this hook: the two come from different endpoints,
 * and refreshing only the list leaves a chart that stops moving while rows
 * keep arriving underneath it.
 *
 * Backed by `useVisibilityAwareInterval`, so background tabs pause polling,
 * returning tabs catch up once, in-flight async ticks do not overlap, and
 * cycles are jittered to avoid synchronized bursts.
 */
const useLiveLogsRefresh: UseLiveLogsRefreshFunction = (
  options: LiveLogsRefreshOptions,
): void => {
  const { isLive, isEligible, intervalInMs } = options;

  useVisibilityAwareInterval(
    (): void | Promise<void> => {
      const logsResult: void | Promise<void> = options.refreshLogs();
      const histogramResult: void | Promise<void> = options.refreshHistogram();

      if (isPromiseLike(logsResult) || isPromiseLike(histogramResult)) {
        return Promise.all([logsResult, histogramResult]).then(() => {
          return undefined;
        });
      }

      return undefined;
    },
    isLive && isEligible ? intervalInMs : null,
    {
      immediate: true,
      jitterRatio: options.jitterRatio,
      random: options.random,
    },
  );
};

export default useLiveLogsRefresh;
