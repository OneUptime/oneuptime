import AsyncStorage from "@react-native-async-storage/async-storage";
import { AppState, Platform } from "react-native";
import { renderHook, waitFor } from "@testing-library/react-native";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { usePushNotifications } from "./usePushNotifications";
import * as pushDeviceApi from "../api/pushDevice";
import * as setupModule from "../notifications/setup";
import {
  setPushTransportPreference,
  setUnifiedPushBridgeForTesting,
} from "../notifications/unifiedPush";

jest.mock("../api/pushDevice", () => {
  return {
    registerPushDevice: jest.fn(async () => {
      return { isCriticalAlertEnabled: false };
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

jest.mock("./useProject", () => {
  return {
    useProject: () => {
      return { projectList: [{ _id: "project-airgap-1" }] };
    },
  };
});

function registerSpy(): jest.SpyInstance {
  return pushDeviceApi.registerPushDevice as unknown as jest.SpyInstance;
}

describe("usePushNotifications UnifiedPush registration and fallback", () => {
  beforeEach(async () => {
    await AsyncStorage.clear();
    registerSpy().mockClear();
    registerSpy().mockResolvedValue({ isCriticalAlertEnabled: false } as never);

    jest
      .spyOn(AppState, "addEventListener")
      .mockReturnValue({ remove: jest.fn() } as never);
    jest
      .spyOn(setupModule, "setupNotificationChannels")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(setupModule, "setupNotificationCategories")
      .mockResolvedValue(undefined as never);
  });

  afterEach(() => {
    setUnifiedPushBridgeForTesting(null);
    jest.restoreAllMocks();
  });

  test("registers via UnifiedPush directly on Android when UnifiedPush preference is enabled", async () => {
    if (Platform.OS !== "android") {
      return;
    }

    const expoTokenSpy: jest.SpyInstance = jest
      .spyOn(setupModule, "requestPermissionsAndGetToken")
      .mockResolvedValue("ExponentPushToken[should-not-use]" as never);

    await setPushTransportPreference("unifiedpush");
    setUnifiedPushBridgeForTesting({
      getDistributors: async () => {
        return ["io.heckel.ntfy"];
      },
      registerDistributor: async () => {
        return "https://ntfy.corp.internal/up-123";
      },
    });

    await renderHook(() => {
      return usePushNotifications(null);
    });

    await waitFor(() => {
      expect(registerSpy()).toHaveBeenCalledTimes(1);
    });

    expect(expoTokenSpy).not.toHaveBeenCalled();
    const callArg: Record<string, unknown> = registerSpy().mock
      .calls[0]![0] as Record<string, unknown>;
    expect(callArg["deviceType"]).toBe("unifiedpush");
    expect(callArg["projectId"]).toBe("project-airgap-1");
    expect(JSON.parse(callArg["deviceToken"] as string)["endpoint"]).toBe(
      "https://ntfy.corp.internal/up-123",
    );
  });

  test("automatically falls back to UnifiedPush on de-Googled Android when Expo token is unavailable", async () => {
    if (Platform.OS !== "android") {
      return;
    }

    // Use short retry wait via fake timers? Instead, test auto-fallback when Expo returns null on 3 retries by mocking setTimeout immediately.
    const realSetTimeout: typeof setTimeout = global.setTimeout;
    jest.spyOn(global, "setTimeout").mockImplementation(((fn: () => void) => {
      return realSetTimeout(fn, 0);
    }) as typeof setTimeout);

    jest
      .spyOn(setupModule, "requestPermissionsAndGetToken")
      .mockResolvedValue(null as never);

    setUnifiedPushBridgeForTesting({
      getDistributors: async () => {
        return ["io.heckel.ntfy"];
      },
      registerDistributor: async () => {
        return "https://ntfy.corp.internal/up-fallback-42";
      },
    });

    await renderHook(() => {
      return usePushNotifications(null);
    });

    await waitFor(() => {
      expect(registerSpy()).toHaveBeenCalledTimes(1);
    });

    const callArg: Record<string, unknown> = registerSpy().mock
      .calls[0]![0] as Record<string, unknown>;
    expect(callArg["deviceType"]).toBe("unifiedpush");
    expect(JSON.parse(callArg["deviceToken"] as string)["endpoint"]).toBe(
      "https://ntfy.corp.internal/up-fallback-42",
    );
  });
});
