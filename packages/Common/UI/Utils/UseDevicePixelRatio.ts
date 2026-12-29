import { useSyncExternalStore } from "react";

/*
 * How many of the screen's pixels one CSS pixel covers: 1 on a plain screen,
 * 2 or 3 on a dense one, 1.25 on a laptop scaled to 125% - each times the
 * browser's zoom. For a layout that has to land on whole pixels of the screen
 * (Components/Graphs/DayBars), which CSS alone has no unit for.
 *
 * It is read while the page is first drawn, so nothing is laid out for
 * another screen first, and again whenever it changes: the reader zooms, or
 * moves the window to another screen.
 */
export const getDevicePixelRatio: () => number = (): number => {
  const ratio: number =
    typeof window === "undefined" ? 1 : window.devicePixelRatio;

  return ratio > 0 ? ratio : 1;
};

/*
 * One watch over the window for everything on the page that asks: a status
 * page draws a strip of bars for each of its resources.
 */
const listeners: Set<() => void> = new Set<() => void>();
let currentScreen: MediaQueryList | null = null;

const stopWatchingScreen: () => void = (): void => {
  currentScreen?.removeEventListener?.("change", onScreenChange);
  currentScreen = null;
};

/*
 * A media query for exactly the ratio there is now, which stops matching the
 * moment there is another one. It tells of a window moved to another screen,
 * which need not resize it.
 */
const watchScreen: () => void = (): void => {
  stopWatchingScreen();
  currentScreen =
    window.matchMedia?.(`(resolution: ${getDevicePixelRatio()}dppx)`) || null;
  currentScreen?.addEventListener?.("change", onScreenChange);
};

const tellListeners: () => void = (): void => {
  for (const listener of Array.from(listeners)) {
    listener();
  }
};

function onScreenChange(): void {
  watchScreen();
  tellListeners();
}

const subscribe: (listener: () => void) => () => void = (
  listener: () => void,
): (() => void) => {
  if (listeners.size === 0) {
    watchScreen();
    // Safari tells of a zoom by the resize alone, not by the media query.
    window.addEventListener("resize", tellListeners);
  }

  listeners.add(listener);

  return () => {
    listeners.delete(listener);

    if (listeners.size === 0) {
      stopWatchingScreen();
      window.removeEventListener("resize", tellListeners);
    }
  };
};

const getServerDevicePixelRatio: () => number = (): number => {
  return 1;
};

const useDevicePixelRatio: () => number = (): number => {
  return useSyncExternalStore(
    subscribe,
    getDevicePixelRatio,
    getServerDevicePixelRatio,
  );
};

export default useDevicePixelRatio;
