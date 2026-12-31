import * as Notifications from "expo-notifications";
import { Platform } from "react-native";
import {
  requestPermissionsAndGetToken,
  setupNotificationCategories,
  setupNotificationChannels,
} from "./setup";
import * as PageAlarm from "./pageAlarm";
import * as UnifiedPush from "./unifiedPush";
import {
  ACKNOWLEDGE_PAGE_ACTION,
  ACKNOWLEDGE_TEST_PAGE_ACTION,
  ESCALATE_PAGE_ACTION,
  MARK_PAGE_SEEN_ACTION,
  ON_CALL_OBSERVER_PAGE_CATEGORY,
  ON_CALL_PAGE_CATEGORY,
  ON_CALL_TEST_PAGE_CATEGORY,
} from "./categories";
import logger from "../utils/logger";
import { describe, expect, test, beforeEach, afterEach } from "@jest/globals";

/*
 * Creating the channels is what makes the server's channel ids mean anything:
 * a page on a channel the phone does not have is not an error on Android, it
 * just arrives with default settings. The alarm channels critical pages ring
 * on are made by the app's native module (pageAlarm.ts), the ordinary ones
 * here.
 */

function setPlatform(os: "ios" | "android"): void {
  (Platform as unknown as { OS: string }).OS = os;
}

function createdChannelIds(spy: jest.SpyInstance): Array<string> {
  return spy.mock.calls.map((call: Array<unknown>) => {
    return call[0] as string;
  });
}

describe("setupNotificationChannels", () => {
  let channelSpy: jest.SpyInstance;
  let alarmSpy: jest.SpyInstance;

  beforeEach(() => {
    channelSpy = jest
      .spyOn(Notifications, "setNotificationChannelAsync")
      .mockResolvedValue(null as never);
    alarmSpy = jest
      .spyOn(PageAlarm, "preparePageAlarm")
      .mockResolvedValue(undefined);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("has the alarm channels made on Android, for critical pages", async () => {
    setPlatform("android");

    await setupNotificationChannels();

    expect(alarmSpy).toHaveBeenCalledTimes(1);
  });

  test("creates the ordinary channels itself, and none under a critical page's name", async () => {
    /*
     * The channels older versions made for critical pages are taken away once
     * their alarm channels are there. Android gives a channel made again under
     * its old id its old settings back - the silent ones of #21022.
     */
    setPlatform("android");

    await setupNotificationChannels();

    expect(createdChannelIds(channelSpy)).toEqual([
      "oncall_high",
      "oncall_normal",
      "oncall_low",
    ]);
  });

  test("creates nothing on iOS, which has no channels", async () => {
    setPlatform("ios");

    await setupNotificationChannels();

    expect(channelSpy).not.toHaveBeenCalled();
    expect(alarmSpy).not.toHaveBeenCalled();
  });

  test("one failing channel does not stop the others being created", async () => {
    // The channels are independent, and each kind of push matters by itself.
    setPlatform("android");

    channelSpy.mockRejectedValueOnce(new Error("channel refused") as never);

    await setupNotificationChannels();

    expect(createdChannelIds(channelSpy)).toEqual([
      "oncall_high",
      "oncall_normal",
      "oncall_low",
    ]);
  });

  test("alarm channels that cannot be made do not stop the ordinary ones, and the failure is logged", async () => {
    setPlatform("android");
    const failure: Error = new Error("binder died");
    alarmSpy.mockRejectedValue(failure);
    const logSpy: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation(() => {});

    await expect(setupNotificationChannels()).resolves.toBeUndefined();

    expect(createdChannelIds(channelSpy)).toEqual([
      "oncall_high",
      "oncall_normal",
      "oncall_low",
    ]);
    expect(logSpy).toHaveBeenCalledWith(
      expect.stringContaining("alarm channels"),
      failure,
    );
  });

  test("a failing channel does not throw out of setup", async () => {
    /*
     * This runs from a useEffect on app launch. An unhandled rejection there
     * is an app-wide crash on start.
     */
    setPlatform("android");

    channelSpy.mockRejectedValue(new Error("channels unavailable") as never);

    await expect(setupNotificationChannels()).resolves.toBeUndefined();
  });

  test("is safe to run again on every launch", async () => {
    setPlatform("android");

    await setupNotificationChannels();
    await setupNotificationChannels();

    expect(alarmSpy).toHaveBeenCalledTimes(2);
    expect(channelSpy).toHaveBeenCalledTimes(6);
  });
});

/*
 * The Expo push token is a credential, not an identifier. It is the address
 * that pages this responder's handset: anyone holding it can deliver a
 * notification indistinguishable from a real OneUptime page, which on a
 * critical-alert channel means it can wake somebody through Do Not Disturb.
 *
 * The device log is not a private place for it. On Android any app holding
 * READ_LOGS on a rooted or developer handset can read the whole buffer, and
 * logger output is also what gets swept into bug reports the responder files
 * and into crash-reporter breadcrumbs that leave the device entirely. This
 * function runs on every launch, so a token printed here is printed
 * constantly.
 */
describe("setupNotificationCategories", () => {
  /*
   * The server names ON_CALL_PAGE on every responder's page and
   * ON_CALL_OBSERVER_PAGE on every observer's; without them on the phone the
   * push arrives with no actions, as before. The two categories earlier
   * builds registered - which no server ever named, and whose Acknowledge
   * did nothing - are taken off.
   */
  let categorySpy: jest.SpyInstance;
  let deleteSpy: jest.SpyInstance;

  beforeEach(() => {
    categorySpy = jest
      .spyOn(Notifications, "setNotificationCategoryAsync")
      .mockResolvedValue(null as never);
    deleteSpy = jest
      .spyOn(Notifications, "deleteNotificationCategoryAsync")
      .mockResolvedValue(true as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test.each(["ios", "android"] as Array<"ios" | "android">)(
    "on %s, registers the responder's category with Acknowledge and Escalate, the observer's with I've seen it, and the test page's with Acknowledge test page",
    async (os: "ios" | "android") => {
      setPlatform(os);

      await setupNotificationCategories();

      expect(
        categorySpy.mock.calls.map((call: Array<unknown>) => {
          const [identifier, actions] = call as [
            string,
            Array<{ identifier: string; buttonTitle: string }>,
          ];

          return [
            identifier,
            actions.map((action: { identifier: string }) => {
              return action.identifier;
            }),
          ];
        }),
      ).toEqual([
        [
          ON_CALL_PAGE_CATEGORY,
          [ACKNOWLEDGE_PAGE_ACTION, ESCALATE_PAGE_ACTION],
        ],
        [ON_CALL_OBSERVER_PAGE_CATEGORY, [MARK_PAGE_SEEN_ACTION]],
        [ON_CALL_TEST_PAGE_CATEGORY, [ACKNOWLEDGE_TEST_PAGE_ACTION]],
      ]);
    },
  );

  test("a category the phone refuses leaves the others in place", async () => {
    const errorSpy: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation(() => {
        return undefined;
      });
    categorySpy.mockRejectedValueOnce(new Error("not allowed"));

    await setupNotificationCategories();

    expect(categorySpy).toHaveBeenCalledTimes(3);
    expect(categorySpy.mock.calls[1]![0]).toBe(ON_CALL_OBSERVER_PAGE_CATEGORY);
    expect(categorySpy.mock.calls[2]![0]).toBe(ON_CALL_TEST_PAGE_CATEGORY);
    expect(errorSpy).toHaveBeenCalledTimes(1);
  });

  test("takes the categories no server ever named off the phone", async () => {
    await setupNotificationCategories();

    expect(
      deleteSpy.mock.calls.map((call: Array<unknown>) => {
        return call[0];
      }),
    ).toEqual(["INCIDENT_ACTIONS", "ALERT_ACTIONS"]);
    expect(categorySpy).not.toHaveBeenCalledWith(
      "INCIDENT_ACTIONS",
      expect.anything(),
    );
  });

  test("a category the phone refuses is logged, and never stops the app starting", async () => {
    const errorSpy: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation(() => {
        return undefined;
      });
    categorySpy.mockRejectedValueOnce(new Error("not allowed"));
    deleteSpy.mockRejectedValue(new Error("not there"));

    await expect(setupNotificationCategories()).resolves.toBeUndefined();
    expect(errorSpy).toHaveBeenCalledWith(
      `[PushNotifications] Failed to set notification category ${ON_CALL_PAGE_CATEGORY}:`,
      expect.any(Error),
    );
    // Both retired categories were still asked to go.
    expect(deleteSpy).toHaveBeenCalledTimes(2);
  });
});

describe("requestPermissionsAndGetToken", () => {
  /*
   * Deliberately not the token from the shared setup mock, and deliberately
   * two distinguishable halves. Asserting only on the whole string would pass
   * against a log line that printed the interesting half of it - masking that
   * keeps a usable fragment is still a leak, so the inner secret is asserted
   * on separately.
   */
  const TOKEN_SECRET: string = "aVerySecretHandsetAddress";
  const PUSH_TOKEN: string = `ExponentPushToken[${TOKEN_SECRET}]`;

  let infoSpy: jest.SpyInstance;

  function loggedLines(): string {
    return infoSpy.mock.calls
      .map((call: Array<unknown>) => {
        return call
          .map((argument: unknown) => {
            return String(argument);
          })
          .join(" ");
      })
      .join("\n");
  }

  beforeEach(() => {
    infoSpy = jest.spyOn(logger, "info").mockImplementation((): void => {
      return undefined;
    });

    jest
      .spyOn(Notifications, "getExpoPushTokenAsync")
      .mockResolvedValue({ data: PUSH_TOKEN, type: "expo" } as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("returns the token to its caller, which still needs it", async () => {
    /*
     * Pinned alongside the logging assertions so that "stop logging it" can
     * never be satisfied by no longer obtaining it - the caller registers this
     * token with the server, and without it the handset is never paged at all.
     */
    await expect(requestPermissionsAndGetToken()).resolves.toBe(PUSH_TOKEN);
  });

  test("never writes the push token to the log", async () => {
    await requestPermissionsAndGetToken();

    expect(loggedLines()).not.toContain(PUSH_TOKEN);
  });

  test("never writes even part of the push token to the log", async () => {
    await requestPermissionsAndGetToken();

    expect(loggedLines()).not.toContain(TOKEN_SECRET);
  });

  test("still records that a token was obtained, which is the diagnostic worth keeping", async () => {
    await requestPermissionsAndGetToken();

    expect(loggedLines()).toContain("obtained push token");
  });
});

/*
 * The app registers its push token again whenever it comes back from the
 * background, so a phone the server stopped sending to (Expo said its token
 * was gone) comes back when its app is opened. Only the start of the app
 * asks for notification permission: switching back to the app must never
 * bring the prompt back.
 */
describe("requestPermissionsAndGetToken asks for permission only when told to", () => {
  let getPermissions: jest.SpyInstance;
  let requestPermissions: jest.SpyInstance;
  let getToken: jest.SpyInstance;

  beforeEach(() => {
    jest.spyOn(logger, "info").mockImplementation((): void => {
      return undefined;
    });
    jest.spyOn(logger, "warn").mockImplementation((): void => {
      return undefined;
    });

    getPermissions = jest.spyOn(Notifications, "getPermissionsAsync");
    requestPermissions = jest
      .spyOn(Notifications, "requestPermissionsAsync")
      .mockResolvedValue({ status: "granted", ios: {} } as never);
    getToken = jest
      .spyOn(Notifications, "getExpoPushTokenAsync")
      .mockResolvedValue({
        data: "ExponentPushToken[asked]",
        type: "expo",
      } as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("by default - when the app starts - it asks, and returns the token once granted", async () => {
    getPermissions.mockResolvedValue({ status: "undetermined" } as never);

    await expect(requestPermissionsAndGetToken()).resolves.toBe(
      "ExponentPushToken[asked]",
    );
    expect(requestPermissions).toHaveBeenCalledTimes(1);
  });

  test("told not to ask, it does not, and has no token to register", async () => {
    getPermissions.mockResolvedValue({ status: "denied" } as never);

    await expect(
      requestPermissionsAndGetToken({ askForPermission: false }),
    ).resolves.toBeNull();
    expect(requestPermissions).not.toHaveBeenCalled();
    expect(getToken).not.toHaveBeenCalled();
  });

  test("told not to ask, a permission already granted - in the system settings, say - still gets the token", async () => {
    getPermissions.mockResolvedValue({ status: "granted" } as never);

    await expect(
      requestPermissionsAndGetToken({ askForPermission: false }),
    ).resolves.toBe("ExponentPushToken[asked]");
    expect(requestPermissions).not.toHaveBeenCalled();
  });
});

describe("requestPermissionsAndGetToken on a phone without Google", () => {
  let register: jest.SpyInstance;

  beforeEach(() => {
    setPlatform("android");
    jest.spyOn(UnifiedPush, "usesUnifiedPush").mockResolvedValue(true);
    register = jest
      .spyOn(UnifiedPush, "registerUnifiedPush")
      .mockResolvedValue("push-app-token");
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("asks for the permission, and takes the token from the push app, which it may ask the person for as well", async () => {
    jest
      .spyOn(Notifications, "getPermissionsAsync")
      .mockResolvedValue({ status: "undetermined" } as never);
    const ask: jest.SpyInstance = jest
      .spyOn(Notifications, "requestPermissionsAsync")
      .mockResolvedValue({ status: "granted" } as never);
    const expo: jest.SpyInstance = jest.spyOn(
      Notifications,
      "getExpoPushTokenAsync",
    );
    expo.mockClear();

    expect(await requestPermissionsAndGetToken()).toBe("push-app-token");

    expect(ask).toHaveBeenCalledTimes(1);
    expect(register).toHaveBeenCalledWith(true);
    expect(expo).not.toHaveBeenCalled();
  });

  test("without the permission it registers nothing: the phone could show no page", async () => {
    jest
      .spyOn(Notifications, "getPermissionsAsync")
      .mockResolvedValue({ status: "denied" } as never);

    expect(
      await requestPermissionsAndGetToken({ askForPermission: false }),
    ).toBeNull();

    expect(register).not.toHaveBeenCalled();
  });
});
