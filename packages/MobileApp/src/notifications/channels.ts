import * as Notifications from "expo-notifications";

/*
 * Android channel ids. These must match
 * Common/Types/PushNotification/AndroidNotificationChannel.ts on the server,
 * which names a channel in every push.
 *
 * The critical ones say which alarm sound a page plays, and no more: the
 * phone plays it on an alarm channel of its own (modules/page-alarm), and has
 * no channel by the name the server uses. The others are the channels below.
 */
export const NotificationChannelId: {
  readonly CRITICAL: "oncall_critical";
  readonly CRITICAL_KLAXON: "oncall_critical_klaxon";
  readonly CRITICAL_SIREN: "oncall_critical_siren";
  readonly CRITICAL_DIGITAL: "oncall_critical_digital";
  readonly CRITICAL_SMOKE_ALARM: "oncall_critical_smoke_alarm";
  readonly CRITICAL_RISING: "oncall_critical_rising";
  readonly HIGH: "oncall_high";
  readonly NORMAL: "oncall_normal";
  readonly LOW: "oncall_low";
} = {
  CRITICAL: "oncall_critical",
  CRITICAL_KLAXON: "oncall_critical_klaxon",
  CRITICAL_SIREN: "oncall_critical_siren",
  CRITICAL_DIGITAL: "oncall_critical_digital",
  CRITICAL_SMOKE_ALARM: "oncall_critical_smoke_alarm",
  CRITICAL_RISING: "oncall_critical_rising",
  HIGH: "oncall_high",
  NORMAL: "oncall_normal",
  LOW: "oncall_low",
} as const;

export type NotificationChannelIdValue =
  (typeof NotificationChannelId)[keyof typeof NotificationChannelId];

/*
 * The ordinary on-call channel: loud, but it respects the ringer switch and Do
 * Not Disturb like any other notification. This is where every page goes for a
 * responder who has not opted this device into critical alerts, and it is the
 * channel the server names by default.
 */
export const HIGH_CHANNEL: Notifications.NotificationChannelInput = {
  name: "High Priority",
  description:
    "On-call pages and other time-sensitive notifications. Follows your device's silent and Do Not Disturb settings.",
  importance: Notifications.AndroidImportance.HIGH,
  sound: "default",
  vibrationPattern: [0, 250, 250, 250],
  enableVibrate: true,
  lockscreenVisibility: Notifications.AndroidNotificationVisibility.PUBLIC,
};

export const NORMAL_CHANNEL: Notifications.NotificationChannelInput = {
  name: "Normal Priority",
  description: "General OneUptime notifications.",
  importance: Notifications.AndroidImportance.DEFAULT,
  sound: "default",
};

export const LOW_CHANNEL: Notifications.NotificationChannelInput = {
  name: "Low Priority",
  description: "Informational updates that do not need your attention now.",
  importance: Notifications.AndroidImportance.LOW,
};

/*
 * The channels made here. Critical pages have theirs from the app's native
 * module (pageAlarm.ts).
 *
 * Android freezes a channel's settings when it is made, so that an app update
 * cannot undo what a person changed: changing any of these means shipping a
 * new channel id, not editing the object.
 */
export const NOTIFICATION_CHANNELS: ReadonlyArray<{
  id: NotificationChannelIdValue;
  channel: Notifications.NotificationChannelInput;
}> = [
  { id: NotificationChannelId.HIGH, channel: HIGH_CHANNEL },
  { id: NotificationChannelId.NORMAL, channel: NORMAL_CHANNEL },
  { id: NotificationChannelId.LOW, channel: LOW_CHANNEL },
];
