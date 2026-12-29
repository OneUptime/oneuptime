import AsyncStorage from "@react-native-async-storage/async-storage";
import * as Notifications from "expo-notifications";
import { Platform } from "react-native";
import { renderHook, waitFor } from "@testing-library/react-native";
import { usePushNotifications } from "./usePushNotifications";
import * as pushDeviceApi from "../api/pushDevice";
import * as setupModule from "../notifications/setup";
import * as PageAlarm from "../notifications/pageAlarm";
import { pageSound, pageSoundWithoutAccess } from "../__tests__/fakePageAlarm";
import {
  setCriticalAlertSound,
  setCriticalAlertsEnabled,
  setCriticalAlertVolume,
} from "../storage/preferences";
import { describe, expect, test, beforeEach, afterEach } from "@jest/globals";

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

jest.mock("./useProject", () => {
  return {
    useProject: () => {
      return { projectList: [{ _id: "project-1" }, { _id: "project-2" }] };
    },
  };
});

/*
 * Registration is where the responder's choice is RESTATED to the server, and
 * it is the path nobody thinks about.
 *
 * Each project a responder belongs to gets its own UserPush row, and a row
 * created without the flag defaults to off. So a responder who turned critical
 * alerts on last month and joined a new project this morning would be paged
 * loudly for the old projects and silently for the new one - with nothing in
 * any UI to suggest the two differ. Reinstalling the app, or being issued a
 * fresh Expo push token, has the same effect across every project at once.
 */

function registerSpy(): jest.SpyInstance {
  return pushDeviceApi.registerPushDevice as unknown as jest.SpyInstance;
}

// The platform this project runs as; a test that changes it puts it back.
const PROJECT_PLATFORM: string = Platform.OS;

afterEach(() => {
  (Platform as unknown as { OS: string }).OS = PROJECT_PLATFORM;
});

/*
 * The phone's system allows critical alerts: iOS reports the permission,
 * and on Android the alarm channels may interrupt Do Not Disturb. Both are
 * set, so the test reads the same on either platform.
 */
function allowCriticalAlertsOnThePhone(): void {
  jest.spyOn(Notifications, "getPermissionsAsync").mockResolvedValue({
    status: "granted",
    ios: { allowsCriticalAlerts: true },
  } as never);
  jest.spyOn(PageAlarm, "readPageSound").mockResolvedValue(pageSound());
}

describe("Push registration restates the critical alert preference", () => {
  beforeEach(async () => {
    await AsyncStorage.clear();
    registerSpy().mockClear();
    registerSpy().mockResolvedValue(undefined as never);

    jest
      .spyOn(setupModule, "requestPermissionsAndGetToken")
      .mockResolvedValue("ExponentPushToken[handset]" as never);
    jest
      .spyOn(setupModule, "setupNotificationChannels")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(setupModule, "setupNotificationCategories")
      .mockResolvedValue(undefined as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("sends the stored opt-in for every project", async () => {
    await setCriticalAlertsEnabled(true);
    allowCriticalAlertsOnThePhone();

    await renderHook(() => {
      return usePushNotifications(null);
    });

    await waitFor(() => {
      expect(registerSpy()).toHaveBeenCalledTimes(2);
    });

    for (const call of registerSpy().mock.calls) {
      expect(
        (call[0] as { isCriticalAlertEnabled: boolean }).isCriticalAlertEnabled,
      ).toBe(true);
    }
  });

  /*
   * What the phone will really do, not the switch alone: the maintainer
   * turned critical alerts off in a way that left the switch's stored choice
   * on, and every registration went on telling the server "on".
   */
  test("sends false for every project when iOS no longer allows critical alerts, whatever the switch was", async () => {
    (Platform as unknown as { OS: string }).OS = "ios";
    await setCriticalAlertsEnabled(true);
    jest.spyOn(Notifications, "getPermissionsAsync").mockResolvedValue({
      status: "granted",
      ios: { allowsCriticalAlerts: false },
    } as never);

    await renderHook(() => {
      return usePushNotifications(null);
    });

    await waitFor(() => {
      expect(registerSpy()).toHaveBeenCalledTimes(2);
    });

    for (const call of registerSpy().mock.calls) {
      expect(
        (call[0] as { isCriticalAlertEnabled: boolean }).isCriticalAlertEnabled,
      ).toBe(false);
    }
  });

  test("sends false for every project when Android's alarm channel cannot ring through Do Not Disturb", async () => {
    (Platform as unknown as { OS: string }).OS = "android";
    await setCriticalAlertsEnabled(true);
    jest
      .spyOn(PageAlarm, "readPageSound")
      .mockResolvedValue(pageSoundWithoutAccess());

    await renderHook(() => {
      return usePushNotifications(null);
    });

    await waitFor(() => {
      expect(registerSpy()).toHaveBeenCalledTimes(2);
    });

    for (const call of registerSpy().mock.calls) {
      expect(
        (call[0] as { isCriticalAlertEnabled: boolean }).isCriticalAlertEnabled,
      ).toBe(false);
    }
  });

  test("sends false when the switch is off, though the phone would allow it", async () => {
    await setCriticalAlertsEnabled(false);
    allowCriticalAlertsOnThePhone();

    await renderHook(() => {
      return usePushNotifications(null);
    });

    await waitFor(() => {
      expect(registerSpy()).toHaveBeenCalledTimes(2);
    });

    for (const call of registerSpy().mock.calls) {
      expect(
        (call[0] as { isCriticalAlertEnabled: boolean }).isCriticalAlertEnabled,
      ).toBe(false);
    }
  });

  test("sends false when the responder never opted in", async () => {
    await renderHook(() => {
      return usePushNotifications(null);
    });

    await waitFor(() => {
      expect(registerSpy()).toHaveBeenCalled();
    });

    expect(
      (registerSpy().mock.calls[0]![0] as { isCriticalAlertEnabled: boolean })
        .isCriticalAlertEnabled,
    ).toBe(false);
  });

  test("still registers every project with its token", async () => {
    await setCriticalAlertsEnabled(true);

    await renderHook(() => {
      return usePushNotifications(null);
    });

    await waitFor(() => {
      expect(registerSpy()).toHaveBeenCalledTimes(2);
    });

    const projectIds: Array<string> = registerSpy().mock.calls.map(
      (call: Array<unknown>) => {
        return (call[0] as { projectId: string }).projectId;
      },
    );

    expect(projectIds).toEqual(["project-1", "project-2"]);
  });

  test("native platforms still initialize notification actions and cold-start listeners", async () => {
    await renderHook(() => {
      return usePushNotifications(null);
    });

    expect(setupModule.setupNotificationChannels).toHaveBeenCalledTimes(1);
    expect(setupModule.setupNotificationCategories).toHaveBeenCalledTimes(1);
    expect(Notifications.addNotificationReceivedListener).toHaveBeenCalledTimes(
      1,
    );
    expect(
      Notifications.addNotificationResponseReceivedListener,
    ).toHaveBeenCalledTimes(1);
    expect(
      Notifications.getLastNotificationResponseAsync,
    ).toHaveBeenCalledTimes(1);
  });

  test("native notification subscriptions are removed when the hook unmounts", async () => {
    const removeReceived: jest.Mock = jest.fn();
    const removeResponse: jest.Mock = jest.fn();
    jest
      .spyOn(Notifications, "addNotificationReceivedListener")
      .mockReturnValue({
        remove: removeReceived,
      });
    jest
      .spyOn(Notifications, "addNotificationResponseReceivedListener")
      .mockReturnValue({
        remove: removeResponse,
      });
    const view: Awaited<ReturnType<typeof renderHook>> = await renderHook(
      () => {
        return usePushNotifications(null);
      },
    );
    await view.unmount();

    expect(removeReceived).toHaveBeenCalledTimes(1);
    expect(removeResponse).toHaveBeenCalledTimes(1);
  });
});

describe("Push registration restates the alarm the phone chose", () => {
  /*
   * The alarm and the iPhone volume are the device's, like the critical
   * alerts switch, and a new device row - a project joined later, a fresh
   * push token - starts with the system sound at full volume unless the
   * registration says otherwise.
   */
  beforeEach(async () => {
    await AsyncStorage.clear();
    registerSpy().mockClear();
    registerSpy().mockResolvedValue(undefined as never);

    jest
      .spyOn(setupModule, "requestPermissionsAndGetToken")
      .mockResolvedValue("ExponentPushToken[handset]" as never);
    jest
      .spyOn(setupModule, "setupNotificationChannels")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(setupModule, "setupNotificationCategories")
      .mockResolvedValue(undefined as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function registrations(): Promise<
    Array<{ criticalAlertSound?: string; criticalAlertVolume?: number }>
  > {
    await renderHook(() => {
      return usePushNotifications(null);
    });

    await waitFor(() => {
      expect(registerSpy()).toHaveBeenCalledTimes(2);
    });

    return registerSpy().mock.calls.map((call: Array<unknown>) => {
      return call[0] as {
        criticalAlertSound?: string;
        criticalAlertVolume?: number;
      };
    });
  }

  test("sends the stored sound and volume to every project", async () => {
    await setCriticalAlertSound("smoke_alarm");
    await setCriticalAlertVolume(75);

    for (const registration of await registrations()) {
      expect(registration.criticalAlertSound).toBe("smoke_alarm");
      expect(registration.criticalAlertVolume).toBe(75);
    }
  });

  test("a phone that never chose says so: the system sound at full volume", async () => {
    for (const registration of await registrations()) {
      expect(registration.criticalAlertSound).toBe("default");
      expect(registration.criticalAlertVolume).toBe(100);
    }
  });

  test("restates the alarm whether or not critical alerts are on, so turning them on later plays it", async () => {
    await setCriticalAlertsEnabled(false);
    await setCriticalAlertSound("klaxon");

    for (const registration of await registrations()) {
      expect(registration.criticalAlertSound).toBe("klaxon");
    }
  });

  test("a stored sound this build does not offer is restated as the system sound", async () => {
    await AsyncStorage.setItem("oneuptime_critical_alert_sound", "foghorn");
    await AsyncStorage.setItem("oneuptime_critical_alert_volume", "60");

    for (const registration of await registrations()) {
      expect(registration.criticalAlertSound).toBe("default");
      expect(registration.criticalAlertVolume).toBe(100);
    }
  });
});
