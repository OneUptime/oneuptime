import { useEffect, useState } from "react";
import { AppState, type AppStateStatus } from "react-native";

/*
 * A clock the countdowns can re-render from.
 *
 * Without it, "2h 14m left" is written once when the screen mounts and then
 * sits there being wrong - and a stale handoff countdown is worse than none,
 * because the whole reason to put one on the screen is that the reader is
 * about to make a decision based on it.
 *
 * A minute is the resolution the format actually has, so ticking faster would
 * only re-render for nothing. The timer pauses while the app is backgrounded
 * and updates immediately when the app returns to the foreground.
 */
const DEFAULT_INTERVAL_MS: number = 30 * 1000;

export function useNow(intervalMs: number = DEFAULT_INTERVAL_MS): number {
  const [now, setNow] = useState<number>(() => {
    return Date.now();
  });

  useEffect((): (() => void) => {
    let timer: ReturnType<typeof setInterval> | null = null;

    const start: () => void = (): void => {
      if (timer !== null) {
        return;
      }
      timer = setInterval((): void => {
        setNow(Date.now());
      }, intervalMs);
    };

    const stop: () => void = (): void => {
      if (timer !== null) {
        clearInterval(timer);
        timer = null;
      }
    };

    if (
      AppState.currentState !== "background" &&
      AppState.currentState !== "inactive"
    ) {
      start();
    }

    const subscription: { remove: () => void } | undefined =
      AppState.addEventListener("change", (nextState: AppStateStatus): void => {
        if (nextState === "active") {
          setNow(Date.now());
          start();
        } else if (nextState === "background" || nextState === "inactive") {
          stop();
        }
      });

    return (): void => {
      stop();
      subscription?.remove();
    };
  }, [intervalMs]);

  return now;
}
