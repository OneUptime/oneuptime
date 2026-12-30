import AsyncStorage from "@react-native-async-storage/async-storage";
import * as Notifications from "expo-notifications";
import { AppState } from "react-native";
import { act, renderHook, waitFor } from "@testing-library/react-native";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { usePushNotifications } from "./usePushNotifications";
import * as pushDeviceApi from "../api/pushDevice";
import * as UnifiedPush from "../notifications/unifiedPush";

/*
 * A PHONE WITHOUT GOOGLE REGISTERS WITH ITS PUSH APP. What the push app gives
 * is what the server gets, as a UnifiedPush device, and Expo is not asked. The
 * phone registers again as soon as it can when its push app was missing, or
 * has stopped delivering to it.
 */

jest.mock("../api/pushDevice", () => {
  return {
    registerPushDevice: jest.fn(async () => {
      return undefined;
    }),
    unregisterPushDevice: jest.fn(),
    setCriticalAlertsEnabledOnServer: jest.fn(),
  };
});

jest.mock("./useAuth", () => {
  return {
    useAuth: () => {
      return { isAuthenticated: true };
    },
  };
});

const mockProjects: Array<{ _id: string }> = [{ _id: "project-1" }];

jest.mock("./useProject", () => {
  return {
    useProject: () => {
      return { projectList: mockProjects };
    },
  };
});

const TOKEN: string = JSON.stringify({
  endpoint: "https://ntfy.example.com/upaBcDeFgHiJkL?up=1",
  keys: { p256dh: "public-key", auth: "secret" },
});

let registerWithPushApp: jest.SpyInstance;
let pushAppEndsIt: () => void;
let appStateChanges: Array<(state: string) => void>;

function registered(): Array<Record<string, unknown>> {
  return (
    pushDeviceApi.registerPushDevice as unknown as jest.Mock
  ).mock.calls.map((call: Array<unknown>) => {
    return call[0] as Record<string, unknown>;
  });
}

async function openTheApp(): Promise<void> {
  await renderHook(() => {
    return usePushNotifications(null);
  });
}

// The three tries of the app's start are over at once.
function tryAgainAtOnce(): void {
  const wait: typeof setTimeout = global.setTimeout;
  jest.spyOn(global, "setTimeout").mockImplementation(((
    callback: () => void,
  ) => {
    return wait(callback, 0);
  }) as never);
}

beforeEach(async () => {
  await AsyncStorage.clear();
  (pushDeviceApi.registerPushDevice as unknown as jest.Mock).mockClear();
  (Notifications.getExpoPushTokenAsync as unknown as jest.Mock).mockClear();

  appStateChanges = [];
  jest.spyOn(AppState, "addEventListener").mockImplementation(((
    _type: string,
    listener: (state: string) => void,
  ) => {
    appStateChanges.push(listener);
    return { remove: jest.fn() };
  }) as never);

  jest.spyOn(UnifiedPush, "usesUnifiedPush").mockResolvedValue(true);
  registerWithPushApp = jest
    .spyOn(UnifiedPush, "registerUnifiedPush")
    .mockResolvedValue(TOKEN);
  jest
    .spyOn(UnifiedPush, "onUnifiedPushRegistrationLost")
    .mockImplementation((listener: () => void): (() => void) => {
      pushAppEndsIt = listener;
      return jest.fn();
    });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("on a phone without Google", () => {
  test("the server pages it through its push app, and Expo is not asked", async () => {
    await openTheApp();

    await waitFor(() => {
      expect(registered()).toHaveLength(1);
    });

    expect(registered()[0]).toMatchObject({
      deviceToken: TOKEN,
      deviceType: "unifiedpush",
      projectId: "project-1",
    });
    expect(Notifications.getExpoPushTokenAsync).not.toHaveBeenCalled();
  });

  test("a push app that stops delivering is registered with again at once", async () => {
    await openTheApp();
    await waitFor(() => {
      expect(registered()).toHaveLength(1);
    });

    const next: string = TOKEN.replace("aBcDeFgHiJkL", "mNoPqRsTuVwX");
    registerWithPushApp.mockResolvedValue(next as never);
    await act(async () => {
      pushAppEndsIt();
    });

    await waitFor(() => {
      expect(registered()).toHaveLength(2);
    });
    expect(registered()[1]).toMatchObject({ deviceToken: next });
  });

  test("coming back from installing a push app registers, however soon that is", async () => {
    tryAgainAtOnce();
    registerWithPushApp.mockResolvedValue(null as never);

    await openTheApp();
    await waitFor(() => {
      expect(registerWithPushApp).toHaveBeenCalledTimes(3);
    });
    expect(registered()).toHaveLength(0);

    registerWithPushApp.mockResolvedValue(TOKEN as never);
    await act(async () => {
      for (const change of appStateChanges) {
        change("background");
        change("active");
      }
    });

    await waitFor(() => {
      expect(registered()).toHaveLength(1);
    });
    // Coming back never asks anything of the person.
    expect(registerWithPushApp).toHaveBeenLastCalledWith(false);
  });

  test("a person who dismisses the question which push app to use is not asked again", async () => {
    tryAgainAtOnce();
    registerWithPushApp.mockResolvedValue(null as never);

    await openTheApp();

    await waitFor(() => {
      expect(registerWithPushApp).toHaveBeenCalledTimes(3);
    });
    expect(registerWithPushApp.mock.calls).toEqual([[true], [false], [false]]);
  });
});

test("on a phone with Google, Expo's token is registered as the phone's own kind", async () => {
  jest.spyOn(UnifiedPush, "usesUnifiedPush").mockResolvedValue(false);

  await openTheApp();

  await waitFor(() => {
    expect(registered()).toHaveLength(1);
  });
  expect(registered()[0]).toMatchObject({
    deviceToken: "ExponentPushToken[test]",
  });
  expect(registered()[0]).not.toHaveProperty("deviceType");
  expect(registerWithPushApp).not.toHaveBeenCalled();
});
