import { AppState } from "react-native";
import { focusManager, onlineManager } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { startQueryManagers, stopQueryManagers } from "./queryManagers";

/*
 * React Query takes an app to be on the screen and online unless something
 * tells it otherwise, and React Native has nothing that does: the tab bar's
 * badge asked the server on its timer from the background and retried with
 * no network. startQueryManagers tells it, from AppState and NetInfo.
 */

const mockNetInfo: {
  listeners: Array<(state: unknown) => void>;
  unsubscribe: jest.Mock;
} = {
  listeners: [],
  unsubscribe: jest.fn(),
};

jest.mock("@react-native-community/netinfo", () => {
  return {
    __esModule: true,
    default: {
      addEventListener: jest.fn((listener: (state: unknown) => void) => {
        mockNetInfo.listeners.push(listener);
        return mockNetInfo.unsubscribe;
      }),
    },
  };
});

type AppStateHandler = (state: string) => void;

let addAppStateListener: jest.SpyInstance;
let removeAppStateListener: jest.Mock;

function appStateChangesTo(state: string): void {
  const call: Array<unknown> | undefined = addAppStateListener.mock.calls.find(
    (args: Array<unknown>) => {
      return args[0] === "change";
    },
  );

  expect(call).toBeDefined();

  (call![1] as AppStateHandler)(state);
}

function netInfoSays(state: {
  isConnected: boolean | null;
  isInternetReachable?: boolean | null;
}): void {
  mockNetInfo.listeners.forEach((listener: (state: unknown) => void) => {
    listener(state);
  });
}

beforeEach(() => {
  mockNetInfo.listeners = [];
  mockNetInfo.unsubscribe = jest.fn();
  removeAppStateListener = jest.fn();
  addAppStateListener = jest
    .spyOn(AppState, "addEventListener")
    .mockReturnValue({ remove: removeAppStateListener } as never);
});

afterEach(() => {
  stopQueryManagers();
  addAppStateListener.mockRestore();
});

describe("react-query hears whether the app is on the screen", () => {
  test("leaving for the background is away, and coming back is on the screen again", () => {
    startQueryManagers();
    expect(focusManager.isFocused()).toBe(true);

    appStateChangesTo("background");
    expect(focusManager.isFocused()).toBe(false);

    appStateChangesTo("active");
    expect(focusManager.isFocused()).toBe(true);
  });

  test("iOS's inactive - the app switcher, a call, Control Center - is away too", () => {
    startQueryManagers();

    appStateChangesTo("inactive");

    expect(focusManager.isFocused()).toBe(false);
  });

  test("an app started in the background is away from the first moment", () => {
    const realState: string = AppState.currentState;
    (AppState as unknown as { currentState: string }).currentState =
      "background";

    try {
      startQueryManagers();

      expect(focusManager.isFocused()).toBe(false);
    } finally {
      (AppState as unknown as { currentState: string }).currentState =
        realState;
    }
  });
});

describe("react-query hears whether the phone has a network", () => {
  test("no network connected is offline, and one connected again is online", () => {
    startQueryManagers();
    expect(onlineManager.isOnline()).toBe(true);

    netInfoSays({ isConnected: false, isInternetReachable: false });
    expect(onlineManager.isOnline()).toBe(false);

    netInfoSays({ isConnected: true, isInternetReachable: true });
    expect(onlineManager.isOnline()).toBe(true);
  });

  test("NetInfo not knowing yet is not offline", () => {
    startQueryManagers();

    netInfoSays({ isConnected: null, isInternetReachable: null });

    expect(onlineManager.isOnline()).toBe(true);
  });

  test("a network that cannot reach the internet is online: a OneUptime server on it may still answer", () => {
    startQueryManagers();

    netInfoSays({ isConnected: true, isInternetReachable: false });

    expect(onlineManager.isOnline()).toBe(true);
  });
});

describe("Stopping", () => {
  test("stops listening, and puts back react-query's assumption of on the screen and online", () => {
    startQueryManagers();
    appStateChangesTo("background");
    netInfoSays({ isConnected: false });

    stopQueryManagers();

    expect(removeAppStateListener).toHaveBeenCalledTimes(1);
    expect(mockNetInfo.unsubscribe).toHaveBeenCalledTimes(1);
    expect(focusManager.isFocused()).toBe(true);
    expect(onlineManager.isOnline()).toBe(true);
  });

  test("the stop startQueryManagers returns is that stop", () => {
    const stop: () => void = startQueryManagers();

    stop();

    expect(removeAppStateListener).toHaveBeenCalledTimes(1);
    expect(mockNetInfo.unsubscribe).toHaveBeenCalledTimes(1);
  });
});
