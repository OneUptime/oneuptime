import * as Notifications from "expo-notifications";
import {
  HIGH_CHANNEL,
  LOW_CHANNEL,
  NORMAL_CHANNEL,
  NOTIFICATION_CHANNELS,
  NotificationChannelId,
} from "./channels";
import { describe, expect, test } from "@jest/globals";

/*
 * On Android, a channel's settings are frozen when the channel is created and
 * the app can never raise them again - that is a platform guarantee protecting
 * users from apps that get louder after install. A mistake in one cannot be
 * fixed by an update for anybody who already installed the app: only a NEW
 * channel id can.
 *
 * Critical pages ring on channels the app's native module makes
 * (modules/page-alarm); its contract test is
 * src/__tests__/pageAlarmModule.test.ts. Here are the ordinary ones, and the
 * names the server gives all of them.
 */

describe("The ordinary channels stay ordinary", () => {
  test.each([
    ["high", HIGH_CHANNEL],
    ["normal", NORMAL_CHANNEL],
    ["low", LOW_CHANNEL],
  ])(
    "the %s channel does not bypass Do Not Disturb",
    (_label: string, channel: Notifications.NotificationChannelInput) => {
      /*
       * These carry every notification for a responder who has NOT opted in.
       * A bypassDnd that crept onto oncall_high would override the ringer for
       * everybody, permanently, with no setting to turn it back off.
       */
      expect(channel.bypassDnd).toBeFalsy();
    },
  );

  test.each([
    ["high", HIGH_CHANNEL],
    ["normal", NORMAL_CHANNEL],
    ["low", LOW_CHANNEL],
  ])(
    "the %s channel does not use the alarm audio stream",
    (_label: string, channel: Notifications.NotificationChannelInput) => {
      expect(channel.audioAttributes?.usage).toBeUndefined();
    },
  );

  test("the high channel is still loud enough for a page", () => {
    expect(HIGH_CHANNEL.importance).toBe(Notifications.AndroidImportance.HIGH);
    expect(HIGH_CHANNEL.sound).toBe("default");
  });

  test("the low channel makes no sound", () => {
    expect(LOW_CHANNEL.importance).toBe(Notifications.AndroidImportance.LOW);
    expect(LOW_CHANNEL.sound).toBeUndefined();
  });
});

describe("Channel ids match the contract the server sends", () => {
  /*
   * The server names a channel by string id. An id it sends that the app does
   * not know does not error - Android delivers the notification with default
   * settings. These literals are the shared contract with
   * Common/Types/PushNotification/AndroidNotificationChannel.ts, and an app
   * that is years old is still sent the same ones.
   */
  test("the critical channel id is oncall_critical", () => {
    expect(NotificationChannelId.CRITICAL).toBe("oncall_critical");
  });

  test("the default on-call channel id is oncall_high", () => {
    expect(NotificationChannelId.HIGH).toBe("oncall_high");
  });

  test("the remaining ids are unchanged", () => {
    expect(NotificationChannelId.NORMAL).toBe("oncall_normal");
    expect(NotificationChannelId.LOW).toBe("oncall_low");
  });

  test("every id the app creates is distinct", () => {
    const ids: Array<string> = NOTIFICATION_CHANNELS.map(
      (entry: { id: string }) => {
        return entry.id;
      },
    );

    expect(new Set(ids).size).toBe(ids.length);
  });

  test("the ordinary channels are created here, and no critical one", () => {
    /*
     * A critical channel made here again would come back with the settings of
     * the one the app's native module took away: enforced audibility, which a
     * silenced phone silences (#21022).
     */
    expect(
      NOTIFICATION_CHANNELS.map((entry: { id: string }) => {
        return entry.id;
      }),
    ).toEqual(["oncall_high", "oncall_normal", "oncall_low"]);
  });

  test("each alarm sound has a name of its own", () => {
    expect(NotificationChannelId.CRITICAL_KLAXON).toBe(
      "oncall_critical_klaxon",
    );
    expect(NotificationChannelId.CRITICAL_SIREN).toBe("oncall_critical_siren");
    expect(NotificationChannelId.CRITICAL_DIGITAL).toBe(
      "oncall_critical_digital",
    );
    expect(NotificationChannelId.CRITICAL_SMOKE_ALARM).toBe(
      "oncall_critical_smoke_alarm",
    );
    expect(NotificationChannelId.CRITICAL_RISING).toBe(
      "oncall_critical_rising",
    );
  });
});
