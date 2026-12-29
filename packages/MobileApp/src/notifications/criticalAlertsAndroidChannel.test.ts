import * as Notifications from "expo-notifications";
import * as Device from "expo-device";
import { Linking, Platform } from "react-native";
import {
  CriticalAlertAvailability,
  CriticalAlertStatus,
  getCriticalAlertStatus,
  requestCriticalAlertPermission,
} from "./criticalAlerts";
import { setupNotificationChannels } from "./setup";
import { FakePageAlarm } from "../__tests__/fakePageAlarm";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * The alarm channel's whole life on Android, against a phone that keeps its
 * channels by Android's own rules (fakePageAlarm): the app has its channels
 * made when it starts, the responder grants Do Not Disturb access on a system
 * screen, and comes back - with the app still running.
 *
 * The bug these pin: Android settles a channel's bypass when the app WRITES
 * the channel, not when access is granted. The status check used to only
 * READ the channel, so after the responder granted access it went on reading
 * the answer stored at start-up, told them to grant the access they had just
 * granted, and the switch would not stay on until the app was restarted.
 * Asking about a channel now writes it as well.
 */

const ALARM: string = "oncall_alarm";

let android: FakePageAlarm;

function setPlatform(os: "ios" | "android" | "web"): void {
  (Platform as unknown as { OS: string }).OS = os;
}

function setIsDevice(isDevice: boolean): void {
  (Device as unknown as { isDevice: boolean }).isDevice = isDevice;
}

// The app starting: it creates every channel, as usePushNotifications does.
async function appStarts(): Promise<void> {
  await setupNotificationChannels();
}

beforeEach(() => {
  setPlatform("android");
  setIsDevice(true);
  android = new FakePageAlarm();
  android.install();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a fresh install, before Do Not Disturb access", () => {
  test("the app's start creates the alarm channel, which Android stores without the bypass", async () => {
    await appStarts();

    expect(android.stored(ALARM)).toBeDefined();
    expect(android.stored(ALARM)?.bypassDnd).toBe(false);
  });

  test("critical alerts are reported as denied, naming Do Not Disturb access", async () => {
    await appStarts();

    const status: CriticalAlertStatus = await getCriticalAlertStatus();

    expect(status.availability).toBe(CriticalAlertAvailability.Denied);
    expect(status.reason).toContain("Do Not Disturb access");
  });

  test("checking before the app has created its channels creates it, still without the bypass", async () => {
    // A status read that wins the race with the start-up channel setup.
    const status: CriticalAlertStatus = await getCriticalAlertStatus();

    expect(status.availability).toBe(CriticalAlertAvailability.Denied);
    expect(android.stored(ALARM)?.bypassDnd).toBe(false);
  });
});

describe("granting Do Not Disturb access while the app keeps running", () => {
  test("the next check reports critical alerts as granted - no restart needed", async () => {
    await appStarts();
    expect((await getCriticalAlertStatus()).availability).toBe(
      CriticalAlertAvailability.Denied,
    );

    android.grantDoNotDisturbAccess();

    const status: CriticalAlertStatus = await getCriticalAlertStatus();

    expect(status.availability).toBe(CriticalAlertAvailability.Granted);
  });

  test("granting alone changes nothing Android has stored - the check is what turns the bypass on", async () => {
    await appStarts();
    android.grantDoNotDisturbAccess();

    // Exactly what a check that only read the channel would see: still false.
    expect(android.stored(ALARM)?.bypassDnd).toBe(false);

    await getCriticalAlertStatus();

    expect(android.stored(ALARM)?.bypassDnd).toBe(true);
  });

  test("the round trip through the settings screen ends granted", async () => {
    jest.spyOn(Linking, "sendIntent").mockResolvedValue(undefined as never);

    await appStarts();

    // Turning the setting on opens the Do Not Disturb access screen...
    const whileAway: CriticalAlertStatus =
      await requestCriticalAlertPermission();

    expect(whileAway.availability).toBe(CriticalAlertAvailability.Denied);
    expect(Linking.sendIntent).toHaveBeenCalledWith(
      "android.settings.NOTIFICATION_POLICY_ACCESS_SETTINGS",
      expect.anything(),
    );

    // ...the responder allows it there, and comes back to the app.
    android.grantDoNotDisturbAccess();

    expect((await getCriticalAlertStatus()).availability).toBe(
      CriticalAlertAvailability.Granted,
    );
  });

  test("the app restarting afterwards changes nothing - it stays granted", async () => {
    await appStarts();
    android.grantDoNotDisturbAccess();
    await getCriticalAlertStatus();

    await appStarts();

    expect((await getCriticalAlertStatus()).availability).toBe(
      CriticalAlertAvailability.Granted,
    );
  });

  test("access granted before the app ever created the channel is granted from the first check", async () => {
    android.grantDoNotDisturbAccess();
    await appStarts();

    expect(android.stored(ALARM)?.bypassDnd).toBe(true);
    expect((await getCriticalAlertStatus()).availability).toBe(
      CriticalAlertAvailability.Granted,
    );
  });
});

describe("a channel the responder changed in Android's settings", () => {
  test("changed before access was granted: stays denied, because Android will not let the app raise it", async () => {
    /*
     * The one case the check cannot fix. Reporting it as denied is the true
     * answer: pages to this phone will not get through Do Not Disturb.
     */
    await appStarts();
    android.userChangesChannel(ALARM);
    android.grantDoNotDisturbAccess();

    const status: CriticalAlertStatus = await getCriticalAlertStatus();

    expect(status.availability).toBe(CriticalAlertAvailability.Denied);
    expect(android.stored(ALARM)?.bypassDnd).toBe(false);
  });

  test("switched the bypass off after it was granted: the check never switches it back on", async () => {
    await appStarts();
    android.grantDoNotDisturbAccess();
    expect((await getCriticalAlertStatus()).availability).toBe(
      CriticalAlertAvailability.Granted,
    );

    android.userChangesChannel(ALARM, { bypassDnd: false });

    const status: CriticalAlertStatus = await getCriticalAlertStatus();

    expect(status.availability).toBe(CriticalAlertAvailability.Denied);
    expect(android.stored(ALARM)?.bypassDnd).toBe(false);
  });

  test("changed the sound after it was granted: the bypass survives the check", async () => {
    await appStarts();
    android.grantDoNotDisturbAccess();
    await getCriticalAlertStatus();

    android.userChangesChannel(ALARM);

    const status: CriticalAlertStatus = await getCriticalAlertStatus();

    expect(status.availability).toBe(CriticalAlertAvailability.Granted);
    expect(android.stored(ALARM)?.bypassDnd).toBe(true);
  });

  test("let the channel override Do Not Disturb themselves: reported as granted", async () => {
    await appStarts();
    android.userChangesChannel(ALARM, { bypassDnd: true });

    expect((await getCriticalAlertStatus()).availability).toBe(
      CriticalAlertAvailability.Granted,
    );
  });
});

describe("checking again and again", () => {
  test("repeated checks give the same answer and leave the channel as Android stored it", async () => {
    await appStarts();
    android.grantDoNotDisturbAccess();

    const first: CriticalAlertStatus = await getCriticalAlertStatus();
    const storedAfterFirst: unknown = android.stored(ALARM);

    for (let check: number = 0; check < 5; check++) {
      expect(await getCriticalAlertStatus()).toEqual(first);
    }

    expect(android.stored(ALARM)).toEqual(storedAfterFirst);
  });

  test("access withdrawn later does not let the check switch a stored bypass off or on", async () => {
    await appStarts();
    android.grantDoNotDisturbAccess();
    await getCriticalAlertStatus();

    android.revokeDoNotDisturbAccess();
    await getCriticalAlertStatus();

    // Without the access the app's write cannot touch the bypass either way.
    expect(android.stored(ALARM)?.bypassDnd).toBe(true);
  });
});

describe("where there is no alarm channel to ask about", () => {
  test("iOS has none", async () => {
    setPlatform("ios");
    jest
      .spyOn(Notifications, "getPermissionsAsync")
      .mockResolvedValue({ ios: { allowsCriticalAlerts: true } } as never);

    await getCriticalAlertStatus();

    expect(android.reads).toEqual([]);
  });

  test("a simulator is not offered the feature", async () => {
    setIsDevice(false);

    const status: CriticalAlertStatus = await getCriticalAlertStatus();

    expect(status.availability).toBe(CriticalAlertAvailability.Unsupported);
    expect(android.reads).toEqual([]);
  });
});
