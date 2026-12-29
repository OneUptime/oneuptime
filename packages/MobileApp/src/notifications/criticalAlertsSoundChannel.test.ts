import * as Notifications from "expo-notifications";
import * as Device from "expo-device";
import { Linking, Platform } from "react-native";
import {
  CriticalAlertAvailability,
  CriticalAlertStatus,
  getCriticalAlertStatus,
  requestCriticalAlertPermission,
} from "./criticalAlerts";
import {
  CRITICAL_ALERT_SOUND_OPTIONS,
  type CriticalAlertSoundIdValue,
  type CriticalAlertSoundOption,
} from "./criticalAlertSounds";
import { setupNotificationChannels } from "./setup";
import { FakePageAlarm } from "../__tests__/fakePageAlarm";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * Each alarm sound pages on an Android channel of its own, so "can this phone
 * ring through Do Not Disturb?" has become "can the chosen sound's channel?".
 * A status read off the system sound's channel would tell a responder who
 * picked the klaxon they were covered while the klaxon channel stayed silent.
 *
 * Driven against a phone that keeps its channels by Android's own rules
 * (fakePageAlarm), not a mock that flips answers.
 */

let android: FakePageAlarm;

function setPlatform(os: "ios" | "android" | "web"): void {
  (Platform as unknown as { OS: string }).OS = os;
}

function setIsDevice(isDevice: boolean): void {
  (Device as unknown as { isDevice: boolean }).isDevice = isDevice;
}

// Each sound, and the channel this phone plays it on.
const SOUND_CHANNELS: Array<[CriticalAlertSoundIdValue, string]> =
  CRITICAL_ALERT_SOUND_OPTIONS.map((option: CriticalAlertSoundOption) => {
    return [
      option.id,
      option.channelId.replace("oncall_critical", "oncall_alarm"),
    ] as [CriticalAlertSoundIdValue, string];
  });

beforeEach(() => {
  setPlatform("android");
  setIsDevice(true);
  android = new FakePageAlarm();
  android.install();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the app's start", () => {
  test("before Do Not Disturb access, none of them bypasses it", async () => {
    await setupNotificationChannels();

    for (const [, channelId] of SOUND_CHANNELS) {
      expect(android.stored(channelId)?.bypassDnd).toBe(false);
    }
  });

  test("with the access already granted, every one bypasses it from the start", async () => {
    android.grantDoNotDisturbAccess();

    await setupNotificationChannels();

    for (const [, channelId] of SOUND_CHANNELS) {
      expect(android.stored(channelId)?.bypassDnd).toBe(true);
    }
  });
});

describe("granting Do Not Disturb access while the app runs", () => {
  test.each(SOUND_CHANNELS)(
    "the next check reports the %s sound as granted",
    async (sound: CriticalAlertSoundIdValue) => {
      await setupNotificationChannels();
      expect(
        (await getCriticalAlertStatus({ sound: sound })).availability,
      ).toBe(CriticalAlertAvailability.Denied);

      android.grantDoNotDisturbAccess();

      expect(
        (await getCriticalAlertStatus({ sound: sound })).availability,
      ).toBe(CriticalAlertAvailability.Granted);
    },
  );

  test("one check raises the bypass on every sound's channel, so switching alarms later needs no second trip", async () => {
    await setupNotificationChannels();
    android.grantDoNotDisturbAccess();

    await getCriticalAlertStatus();

    for (const [, channelId] of SOUND_CHANNELS) {
      expect(android.stored(channelId)?.bypassDnd).toBe(true);
    }
    expect(
      (await getCriticalAlertStatus({ sound: "rising" })).availability,
    ).toBe(CriticalAlertAvailability.Granted);
  });

  test("the round trip through the access screen ends granted for the chosen sound", async () => {
    jest.spyOn(Linking, "sendIntent").mockResolvedValue(undefined as never);
    await setupNotificationChannels();

    const whileAway: CriticalAlertStatus = await requestCriticalAlertPermission(
      { sound: "smoke_alarm" },
    );

    expect(whileAway.availability).toBe(CriticalAlertAvailability.Denied);

    android.grantDoNotDisturbAccess();

    expect(
      (await getCriticalAlertStatus({ sound: "smoke_alarm" })).availability,
    ).toBe(CriticalAlertAvailability.Granted);
  });
});

describe("the chosen sound's channel is the one that answers", () => {
  test("a klaxon channel the responder changed before granting access stays denied for the klaxon - and only for it", async () => {
    /*
     * Android locks a channel the user changed: the app can no longer raise
     * its bypass. Pages with the klaxon would arrive silently in Do Not
     * Disturb, so the klaxon must read as denied even though every other
     * sound's channel is fine.
     */
    await setupNotificationChannels();
    android.userChangesChannel("oncall_alarm_klaxon");
    android.grantDoNotDisturbAccess();

    expect(
      (await getCriticalAlertStatus({ sound: "klaxon" })).availability,
    ).toBe(CriticalAlertAvailability.Denied);
    expect((await getCriticalAlertStatus()).availability).toBe(
      CriticalAlertAvailability.Granted,
    );
    expect(
      (await getCriticalAlertStatus({ sound: "siren" })).availability,
    ).toBe(CriticalAlertAvailability.Granted);
  });

  test("a siren channel whose bypass the responder switched off reads as denied for the siren", async () => {
    await setupNotificationChannels();
    android.grantDoNotDisturbAccess();
    await getCriticalAlertStatus();

    android.userChangesChannel("oncall_alarm_siren", { bypassDnd: false });

    expect(
      (await getCriticalAlertStatus({ sound: "siren" })).availability,
    ).toBe(CriticalAlertAvailability.Denied);
    // And the check never switches it back on.
    expect(android.stored("oncall_alarm_siren")?.bypassDnd).toBe(false);
  });

  test("a sound channel the responder let through Do Not Disturb themselves reads as granted", async () => {
    await setupNotificationChannels();
    android.userChangesChannel("oncall_alarm_digital", { bypassDnd: true });

    expect(
      (await getCriticalAlertStatus({ sound: "digital" })).availability,
    ).toBe(CriticalAlertAvailability.Granted);
    expect((await getCriticalAlertStatus()).availability).toBe(
      CriticalAlertAvailability.Denied,
    );
  });

  test("no sound given is the system sound's channel", async () => {
    await setupNotificationChannels();
    android.userChangesChannel("oncall_alarm", { bypassDnd: true });

    expect((await getCriticalAlertStatus()).availability).toBe(
      CriticalAlertAvailability.Granted,
    );
    expect(
      (await getCriticalAlertStatus({ sound: "klaxon" })).availability,
    ).toBe(CriticalAlertAvailability.Denied);
  });

  test("a sound this build does not know is answered for the system sound, the one every phone has", async () => {
    await setupNotificationChannels();
    android.userChangesChannel("oncall_alarm", { bypassDnd: true });

    expect(
      (
        await getCriticalAlertStatus({
          sound: "foghorn" as CriticalAlertSoundIdValue,
        })
      ).availability,
    ).toBe(CriticalAlertAvailability.Granted);
  });
});

describe("on iOS the sound changes nothing about the permission", () => {
  test.each(SOUND_CHANNELS)(
    "%s is granted when iOS allows critical alerts, with no channel asked about",
    async (sound: CriticalAlertSoundIdValue) => {
      setPlatform("ios");
      jest.spyOn(Notifications, "getPermissionsAsync").mockResolvedValue({
        status: "granted",
        ios: { allowsCriticalAlerts: true },
      } as never);

      expect(
        (await getCriticalAlertStatus({ sound: sound })).availability,
      ).toBe(CriticalAlertAvailability.Granted);
      expect(android.reads).toEqual([]);
    },
  );
});
