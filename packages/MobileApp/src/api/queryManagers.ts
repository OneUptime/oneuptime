import { AppState, Platform, type AppStateStatus } from "react-native";
import NetInfo, { type NetInfoState } from "@react-native-community/netinfo";
import { focusManager, onlineManager } from "@tanstack/react-query";

/*
 * React Query learns whether the app is on the screen, and whether the phone
 * has a network, from events a browser's window sends. React Native sends
 * neither, so out of the box react-query takes the app to be on the screen
 * and online at all times: a query that refreshes itself on a timer (the tab
 * bar's badge, hooks/useInboxBadgeCount) kept asking the server from the
 * background, and kept retrying with no network at all.
 *
 * This tells react-query the truth: AppState says whether the app is on the
 * screen ("active"; iOS's "inactive" - the app switcher, a call, Control
 * Center - is not), NetInfo says whether the phone has a network.
 *
 * What the app does with that is set per query. The shared client
 * (api/queryClient) keeps every query behaving as it always has - it asks the
 * server whatever NetInfo says, and nothing refetches merely because the app
 * came back or the network did - and the queries that want more say so: the
 * badge stops asking while the app is away or offline, and catches up when it
 * comes back.
 */

/*
 * Online is "a network is connected". NetInfo's isConnected is null until it
 * knows, which is not offline. isInternetReachable is not asked: it is about
 * the internet, and a OneUptime server on a network with no way out to the
 * internet still answers - a badge waiting for the internet would never
 * refresh there.
 */
function isOnline(state: NetInfoState): boolean {
  return state.isConnected !== false;
}

/*
 * Starts telling react-query: called once, when the app starts. The browser
 * preview (web) keeps react-query's own window events, which work there.
 * Returns the stop, which puts react-query back to what it assumed before.
 */
export function startQueryManagers(): () => void {
  if (Platform.OS === "web") {
    return (): void => {
      // Nothing was started.
    };
  }

  focusManager.setEventListener(
    (setFocused: (focused?: boolean) => void): (() => void) => {
      /*
       * A start in the background (a push handled while the app was closed)
       * is away from the screen from the first moment, not once the app next
       * changes state.
       */
      if (
        AppState.currentState === "background" ||
        AppState.currentState === "inactive"
      ) {
        setFocused(false);
      }

      const subscription: { remove: () => void } = AppState.addEventListener(
        "change",
        (state: AppStateStatus): void => {
          setFocused(state === "active");
        },
      );

      return (): void => {
        subscription.remove();
      };
    },
  );

  onlineManager.setEventListener(
    (setOnline: (online: boolean) => void): (() => void) | undefined => {
      if (typeof NetInfo?.addEventListener !== "function") {
        return undefined;
      }

      return NetInfo.addEventListener((state: NetInfoState): void => {
        setOnline(isOnline(state));
      });
    },
  );

  return stopQueryManagers;
}

export function stopQueryManagers(): void {
  // A setup that listens to nothing; setting it removes the listeners above.
  focusManager.setEventListener((): undefined => {
    return undefined;
  });
  onlineManager.setEventListener((): undefined => {
    return undefined;
  });

  // Back to react-query's assumption: on the screen, and online.
  focusManager.setFocused(undefined);
  onlineManager.setOnline(true);
}
