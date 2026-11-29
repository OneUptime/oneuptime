import { MutableRefObject, useEffect, useRef } from "react";

export const DEFAULT_POLL_JITTER_RATIO: number = 0.1;

export interface UseVisibilityAwareIntervalOptions {
  /**
   * Symmetric jitter ratio applied to each scheduled delay.
   * Defaults to 0.1 (±10% of intervalMs). Pass 0 for deterministic timing.
   */
  jitterRatio?: number | undefined;
  /**
   * When true, fires once immediately when activated (or on the first
   * visible transition if the document starts hidden).
   */
  immediate?: boolean | undefined;
  /**
   * Explicit enable/disable flag. Defaults to true whenever intervalMs is a
   * positive finite number.
   */
  enabled?: boolean | undefined;
  /**
   * Injectable random number generator returning a number in [0, 1].
   * Defaults to Math.random.
   */
  random?: (() => number) | undefined;
}

const isPromiseLike: (value: unknown) => value is PromiseLike<unknown> = (
  value: unknown,
): value is PromiseLike<unknown> => {
  return (
    value !== null &&
    (typeof value === "object" || typeof value === "function") &&
    typeof (value as PromiseLike<unknown>).then === "function"
  );
};

const isDocumentHidden: () => boolean = (): boolean => {
  return (
    typeof document !== "undefined" && document.visibilityState === "hidden"
  );
};

export function computeJitteredDelayMs(
  intervalMs: number,
  jitterRatio: number = DEFAULT_POLL_JITTER_RATIO,
  random: () => number = Math.random,
): number {
  const safeInterval: number =
    Number.isFinite(intervalMs) && intervalMs > 0 ? intervalMs : 0;
  const safeRatio: number =
    Number.isFinite(jitterRatio) && jitterRatio > 0 ? jitterRatio : 0;

  if (safeInterval === 0 || safeRatio === 0) {
    return safeInterval;
  }

  const clampedRandom: number = Math.min(1, Math.max(0, random()));
  const offset: number = (2 * clampedRandom - 1) * safeRatio;

  return Math.max(0, Math.round(safeInterval * (1 + offset)));
}

/**
 * Visibility-aware, jittered polling hook backed by chained `setTimeout`s.
 *
 * - Pauses scheduling when `document.visibilityState === "hidden"`.
 * - Fires one immediate catch-up tick on returning to `"visible"` if at least
 *   `intervalMs` has elapsed since the previous tick.
 * - Skips overlapping ticks while a Promise returned by the previous tick is
 *   still pending.
 * - Applies configurable ±jitter (default ±10%) to each cycle so concurrent
 *   browser tabs do not hammer the backend in synchronized waves.
 * - Always reads the latest callback through a ref so parent re-renders never
 *   reset the timer or trap stale closures.
 */
const useVisibilityAwareInterval: (
  callback: () => void | Promise<void>,
  intervalMs: number | null,
  options?: UseVisibilityAwareIntervalOptions,
) => void = (
  callback: () => void | Promise<void>,
  intervalMs: number | null,
  options?: UseVisibilityAwareIntervalOptions,
): void => {
  const callbackRef: MutableRefObject<() => void | Promise<void>> = useRef<
    () => void | Promise<void>
  >(callback);
  callbackRef.current = callback;

  const randomRef: MutableRefObject<() => number> = useRef<() => number>(
    options?.random ?? Math.random,
  );
  randomRef.current = options?.random ?? Math.random;

  const inFlightRef: MutableRefObject<boolean> = useRef<boolean>(false);

  const jitterRatio: number =
    options?.jitterRatio !== undefined
      ? options.jitterRatio
      : DEFAULT_POLL_JITTER_RATIO;
  const immediate: boolean = options?.immediate ?? false;
  const enabled: boolean =
    (options?.enabled ?? true) &&
    intervalMs !== null &&
    Number.isFinite(intervalMs) &&
    intervalMs > 0;

  useEffect(() => {
    if (!enabled || intervalMs === null) {
      return undefined;
    }

    let isActive: boolean = true;
    let timeoutId: ReturnType<typeof setTimeout> | null = null;
    let wasHidden: boolean = isDocumentHidden();
    let lastTickAt: number | null = immediate ? null : Date.now();

    const clearPendingTimeout: () => void = (): void => {
      if (timeoutId !== null) {
        clearTimeout(timeoutId);
        timeoutId = null;
      }
    };

    const invokeTick: () => void = (): void => {
      if (inFlightRef.current) {
        return;
      }

      lastTickAt = Date.now();
      const result: void | Promise<void> = callbackRef.current();

      if (isPromiseLike(result)) {
        inFlightRef.current = true;
        const clearInFlight: () => void = (): void => {
          inFlightRef.current = false;
        };
        result.then(clearInFlight, clearInFlight);
      }
    };

    const scheduleNext: (baseDelayMs: number) => void = (
      baseDelayMs: number,
    ): void => {
      if (!isActive || isDocumentHidden()) {
        return;
      }

      clearPendingTimeout();

      const delayMs: number = computeJitteredDelayMs(
        baseDelayMs,
        jitterRatio,
        randomRef.current,
      );

      timeoutId = setTimeout(() => {
        timeoutId = null;
        if (!isActive || isDocumentHidden()) {
          return;
        }
        try {
          invokeTick();
        } finally {
          if (isActive && !isDocumentHidden()) {
            scheduleNext(intervalMs);
          }
        }
      }, delayMs);
    };

    const handleVisibilityChange: () => void = (): void => {
      if (!isActive) {
        return;
      }

      if (isDocumentHidden()) {
        wasHidden = true;
        clearPendingTimeout();
        return;
      }

      if (!wasHidden) {
        return;
      }

      wasHidden = false;

      if (lastTickAt === null) {
        invokeTick();
        scheduleNext(intervalMs);
        return;
      }

      const elapsedMs: number = Math.max(0, Date.now() - lastTickAt);

      if (elapsedMs >= intervalMs) {
        invokeTick();
        scheduleNext(intervalMs);
        return;
      }

      scheduleNext(Math.max(0, intervalMs - elapsedMs));
    };

    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", handleVisibilityChange);
    }

    if (!wasHidden) {
      if (immediate) {
        invokeTick();
      }
      scheduleNext(intervalMs);
    }

    return () => {
      isActive = false;
      clearPendingTimeout();
      if (typeof document !== "undefined") {
        document.removeEventListener(
          "visibilitychange",
          handleVisibilityChange,
        );
      }
    };
  }, [enabled, intervalMs, immediate, jitterRatio]);
};

export default useVisibilityAwareInterval;
