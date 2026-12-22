import {
  LazyLibrary,
  LazyLibraryLoad,
  useLazyLibraryLoad,
} from "Common/UI/Utils/LazyLibrary";
import { useCallback, useEffect, useState } from "react";

/*
 * A part of the Dashboard's shell that every page mounts and that draws
 * nothing until it is opened: the command palette and Ask AI (#12412). Each
 * is a file of its own, which a page fetches once it has settled, so the
 * page's first load does not wait for it and the first open is still at
 * once. A way in used before then fetches it at once, and opens it the
 * moment it is there (LazyDashboardCommandPalette, LazyAskAiPanel).
 */

/*
 * How long after the shell is drawn its surfaces are fetched unasked, once
 * the page is idle: the page's own route and its first reads go first.
 */
export const SHELL_SURFACE_PREFETCH_DELAY_MS: number = 3000;

// The longest a busy page makes that fetch wait for it to be idle.
export const SHELL_SURFACE_IDLE_TIMEOUT_MS: number = 5000;

/*
 * Calls back once the page has settled: after the delay, when the browser
 * is next idle. Returns what cancels it.
 */
export function whenShellSettled(callback: () => void): () => void {
  let idleHandle: number | null = null;

  const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
    if (typeof window.requestIdleCallback === "function") {
      idleHandle = window.requestIdleCallback(
        () => {
          idleHandle = null;
          callback();
        },
        { timeout: SHELL_SURFACE_IDLE_TIMEOUT_MS },
      );
      return;
    }

    callback();
  }, SHELL_SURFACE_PREFETCH_DELAY_MS);

  return () => {
    clearTimeout(timer);

    if (
      idleHandle !== null &&
      typeof window.cancelIdleCallback === "function"
    ) {
      window.cancelIdleCallback(idleHandle);
    }
  };
}

export interface ShellSurface<T> {
  // The surface, once it is there: null until then.
  surface: T | null;
  // Fetches it now: a way in was used before it was there.
  ask: () => void;
  // Why its last fetch failed, until it is asked for again.
  error: Error | null;
}

export function useShellSurface<T>(library: LazyLibrary<T>): ShellSurface<T> {
  const [isNeeded, setIsNeeded] = useState<boolean>(() => {
    return library.getLoaded() !== null;
  });
  const [hasFailed, setHasFailed] = useState<boolean>(false);

  const load: LazyLibraryLoad<T> = useLazyLibraryLoad(library, isNeeded);

  // Fetched unasked once the page has settled, and only once.
  useEffect(() => {
    if (isNeeded || hasFailed) {
      return;
    }

    return whenShellSettled(() => {
      setIsNeeded(true);
    });
  }, [isNeeded, hasFailed]);

  /*
   * A failed fetch - a lost connection, a file a deploy has since replaced -
   * is not tried again on its own: the next way in used asks again.
   */
  useEffect(() => {
    if (load.error) {
      setHasFailed(true);
      setIsNeeded(false);
    }
  }, [load.error]);

  const ask: () => void = useCallback((): void => {
    setIsNeeded(true);
  }, []);

  return {
    surface: load.library,
    ask: ask,
    error: load.error,
  };
}
