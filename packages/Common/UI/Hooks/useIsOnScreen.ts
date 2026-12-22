import { useEffect, useState } from "react";

/*
 * WHETHER AN ELEMENT IS ON SCREEN.
 *
 * True while any part of the element is inside the window's visible area:
 * not scrolled away, not clipped out by a scrolling box it sits in, not in a
 * part of the page drawn with display: none. A dashboard widget reads on
 * the board's auto-refresh only while it is (DashboardBaseComponent, #12438).
 *
 * One IntersectionObserver watches every element asked about. Until it has
 * said where an element is, and wherever there is no IntersectionObserver
 * (an old browser, a test's page), the element counts as on screen: what
 * cannot be seen to be away is treated as seen.
 */

type OnScreenListener = (isOnScreen: boolean) => void;

const listenersByElement: Map<Element, Set<OnScreenListener>> = new Map<
  Element,
  Set<OnScreenListener>
>();

let sharedObserver: IntersectionObserver | null = null;

function getSharedObserver(): IntersectionObserver | null {
  if (typeof IntersectionObserver === "undefined") {
    return null;
  }

  if (!sharedObserver) {
    sharedObserver = new IntersectionObserver(
      (entries: Array<IntersectionObserverEntry>): void => {
        for (const entry of entries) {
          const listeners: Set<OnScreenListener> | undefined =
            listenersByElement.get(entry.target);

          if (!listeners) {
            continue;
          }

          for (const listener of Array.from(listeners)) {
            listener(entry.isIntersecting);
          }
        }
      },
    );
  }

  return sharedObserver;
}

/*
 * Tells the listener whenever the element comes on screen or leaves it,
 * until the function this returns is called. Answers null, and tells
 * nothing, where the browser cannot say.
 */
export function watchOnScreen(
  element: Element,
  listener: OnScreenListener,
): (() => void) | null {
  const observer: IntersectionObserver | null = getSharedObserver();

  if (!observer) {
    return null;
  }

  let listeners: Set<OnScreenListener> | undefined =
    listenersByElement.get(element);

  if (!listeners) {
    listeners = new Set<OnScreenListener>();
    listenersByElement.set(element, listeners);
    observer.observe(element);
  }

  listeners.add(listener);

  return (): void => {
    const current: Set<OnScreenListener> | undefined =
      listenersByElement.get(element);

    if (!current) {
      return;
    }

    current.delete(listener);

    if (current.size > 0) {
      return;
    }

    listenersByElement.delete(element);
    observer.unobserve(element);

    // Nothing left to watch: the next element asked about gets a new observer.
    if (listenersByElement.size === 0 && sharedObserver === observer) {
      observer.disconnect();
      sharedObserver = null;
    }
  };
}

export interface UseIsOnScreenOptions {
  // False: the element counts as on screen, wherever it is.
  isEnabled?: boolean | undefined;
}

/*
 * Whether the element is on screen. Hand it the element itself (kept with a
 * callback ref), so a new element is watched in place of the old one.
 */
const useIsOnScreen: (
  element: Element | null,
  options?: UseIsOnScreenOptions,
) => boolean = (
  element: Element | null,
  options?: UseIsOnScreenOptions,
): boolean => {
  const isEnabled: boolean = options?.isEnabled ?? true;
  const [isOnScreen, setIsOnScreen] = useState<boolean>(true);

  useEffect(() => {
    if (!isEnabled || !element) {
      setIsOnScreen(true);
      return undefined;
    }

    const stopWatching: (() => void) | null = watchOnScreen(
      element,
      (isElementOnScreen: boolean): void => {
        setIsOnScreen(isElementOnScreen);
      },
    );

    if (!stopWatching) {
      setIsOnScreen(true);
      return undefined;
    }

    return () => {
      stopWatching();
      // A new element, or none, is on screen until it is seen to be away.
      setIsOnScreen(true);
    };
  }, [element, isEnabled]);

  return isEnabled ? isOnScreen : true;
};

export default useIsOnScreen;
