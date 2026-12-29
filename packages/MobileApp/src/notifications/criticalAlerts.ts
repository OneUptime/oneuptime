import * as Notifications from "expo-notifications";
import * as Device from "expo-device";
import Constants from "expo-constants";
import { Linking, Platform } from "react-native";
import {
  getCriticalAlertSoundOption,
  type CriticalAlertSoundIdValue,
} from "./criticalAlertSounds";
import { PageHeldBackBy, readPageSound, type PageSound } from "./pageAlarm";
import logger from "../utils/logger";

/*
 * Whether this device can be made to ring through silent mode, and how to ask
 * for that if it cannot yet.
 *
 * The two platforms grant this in completely different ways and neither one
 * fails loudly when it is missing, which is the whole reason this module
 * exists. A phone that quietly refuses to override Do Not Disturb looks
 * identical to one that was never asked, right up until the 3am page nobody
 * hears - so everything here is written to establish the CURRENT state from
 * the OS rather than from what the app last tried to set.
 *
 *   iOS     - needs Apple's critical-alert entitlement on the build AND the
 *             user's consent, reported back as
 *             permissions.ios.allowsCriticalAlerts - which is null, not
 *             false, until an entitled build has asked for it.
 *   Android - plays a critical page as an alarm (pageAlarm.ts), which rings
 *             on a silenced phone, and in Do Not Disturb as long as that lets
 *             alarms through. Do Not Disturb access is the second way
 *             through, for a phone that silences alarms there and for a page
 *             Google Play services has to draw by itself, so critical alerts
 *             are not on without it. The user gives it in system settings.
 *
 * And a phone that allows everything can still be silent right now: a Samsung
 * on Mute, an alarm volume at zero. That is said as well (phoneNotice).
 */

export enum CriticalAlertAvailability {
  // The OS will let critical alerts through. Safe to turn the setting on.
  Granted = "granted",
  /*
   * Not granted yet. requestCriticalAlertPermission() asks where it can, and
   * the reason says what is still missing.
   *
   * An iOS build without Apple's entitlement lands here too, not in
   * Unsupported: iOS reports it exactly as it reports an entitled build that
   * has not asked yet, so the only way to tell them apart is to ask - which
   * is what turning the setting on does.
   */
  Denied = "denied",
  // Simulator or web: there is no ringer for the OS to override.
  Unsupported = "unsupported",
}

export interface CriticalAlertStatusOptions {
  /*
   * The alarm sound the responder chose. On Android each sound pages on a
   * channel of its own, and the chosen sound's channel is the one that has to
   * bypass Do Not Disturb. Left out, the system sound's channel.
   */
  sound?: CriticalAlertSoundIdValue | undefined;
}

export interface CriticalAlertStatus {
  availability: CriticalAlertAvailability;
  /*
   * What to tell the responder. Kept next to the availability because the same
   * "denied" means two very different chores on the two platforms.
   */
  reason: string;
  /*
   * Set when the OS could not be asked at all. The availability is then the
   * cautious answer for the screen to show (denied), not a reading anything
   * may act on: the server is never told that a phone stopped ringing
   * through over a failed read (notifications/criticalAlertsReport.ts).
   */
  isUncertain?: boolean | undefined;
  /*
   * What the Settings screen says when the responder has Critical On-Call
   * Alerts on and this phone keeps pages from ringing: on a denied status,
   * why the switch reads off; on a granted one, why a page would be silent
   * all the same, with the phone as it is now. `reason` says what to do when
   * turning the switch on, and once it is on, what pages do.
   */
  phoneNotice?: CriticalAlertsPhoneNotice | undefined;
}

/*
 * The footnote under the switch, in the order a responder reads it: what is
 * in the way (said first, in bold), then what on-call pages do meanwhile and
 * what to change - one short line each, beside a button that opens the place.
 */
export interface CriticalAlertsPhoneNotice {
  title: string;
  message: string;
  place: CriticalAlertSettingsPlace;
  /*
   * "danger" while pages do not reach the phone at all (notifications off
   * for the app); "warning" while they still come, but would not ring.
   */
  tone: "warning" | "danger";
  // With AndroidAlarmChannel: the notification channel to open.
  channelId?: string | undefined;
}

/*
 * Where a phoneNotice sends the responder: the phone's settings page that
 * puts it right (openCriticalAlertSettings), or the App Store, which the app
 * does not open for them.
 */
export enum CriticalAlertSettingsPlace {
  IosAppSettings = "ios-app-settings",
  AndroidDoNotDisturbAccess = "android-do-not-disturb-access",
  AndroidDoNotDisturb = "android-do-not-disturb",
  AndroidNotifications = "android-notifications",
  AndroidAlarmChannel = "android-alarm-channel",
  AndroidSound = "android-sound",
  AppStore = "app-store",
}

const IOS_DENIED_REASON: string =
  "iOS has not granted critical alerts to this app. Allow Critical Alerts for OneUptime On-Call in iOS Settings > Notifications.";

const IOS_NOT_OFFERED_REASON: string =
  "iOS does not offer critical alerts to this version of the app, so there is no Critical Alerts switch for it in iOS Settings. Update OneUptime On-Call from the App Store, then try again.";

const IOS_NOTIFICATIONS_OFF_REASON: string =
  "Notifications are turned off for this app. Turn on Allow Notifications for OneUptime On-Call in iOS Settings > Notifications, then try again.";

const ANDROID_DENIED_REASON: string =
  "Android has not granted Do Not Disturb access to this app. Allow it in Settings > Notifications > Do Not Disturb access, then try again.";

const ANDROID_ALARM_DENIED_REASON: string =
  "This alarm may not override Do Not Disturb on this phone. Let it override Do Not Disturb in its notification settings, then try again.";

const ANDROID_NOTIFICATIONS_OFF_REASON: string =
  "Notifications are turned off for this app. Turn them on for OneUptime On-Call in Android's settings, then try again.";

const UNSUPPORTED_REASON: string =
  "Critical alerts are only available on a physical iOS or Android device.";

// The app has no notification channels to play an alarm on before Android 8.
const ANDROID_UNSUPPORTED_REASON: string =
  "Critical alerts need Android 8 or newer.";

const IOS_GRANTED_REASON: string =
  "On-call pages will play a sound even when this device is silenced or in Do Not Disturb.";

const ANDROID_GRANTED_REASON: string =
  "On-call pages ring at your phone's alarm volume, even on silent or in Do Not Disturb.";

/*
 * One UI starts no notification sound at all on Mute or on Vibrate, alarms
 * included, so a Samsung owner is told before it matters. The names are the
 * ones on a Samsung phone.
 */
const SAMSUNG_GRANTED_REASON: string =
  "On-call pages ring at your alarm volume, even in Do not disturb. Keep this phone on Sound: a Samsung stays silent on Mute and Vibrate.";

/*
 * What the Settings screen says when the responder turned Critical On-Call
 * Alerts on and the phone's settings have turned them off since - the
 * switch reads off, and the server sends pages as ordinary notifications
 * (criticalAlertsReport), so the responder is told why, and where to undo it.
 *
 * Short, because it sits under a switch on a phone: where they were turned
 * off, what that costs - the switch's own promise, "override silent mode or
 * Do Not Disturb", undone - and the one switch to turn on, beside a button
 * that opens the page it is on. On an iPhone that button opens this app's
 * page in iOS Settings, where Notifications holds both switches.
 */
export const IOS_CRITICAL_ALERTS_OFF_IN_SETTINGS: CriticalAlertsPhoneNotice = {
  title: "Off in iOS Settings.",
  message:
    "On-call pages will not ring through silent mode or Do Not Disturb. Turn on Critical Alerts under Notifications.",
  place: CriticalAlertSettingsPlace.IosAppSettings,
  tone: "warning",
};

export const IOS_NOTIFICATIONS_OFF_IN_SETTINGS: CriticalAlertsPhoneNotice = {
  title: "Notifications are off in iOS Settings.",
  message:
    "On-call pages do not reach this phone at all. Turn on Allow Notifications.",
  place: CriticalAlertSettingsPlace.IosAppSettings,
  tone: "danger",
};

export const IOS_CRITICAL_ALERTS_NOT_OFFERED: CriticalAlertsPhoneNotice = {
  title: "This version of the app cannot receive critical alerts.",
  message:
    "On-call pages will not ring through silent mode or Do Not Disturb. Update OneUptime On-Call from the App Store.",
  place: CriticalAlertSettingsPlace.AppStore,
  tone: "warning",
};

export const ANDROID_CRITICAL_ALERTS_OFF_IN_SETTINGS: CriticalAlertsPhoneNotice =
  {
    title: "Off in Android settings.",
    message:
      "On-call pages will not ring through Do Not Disturb. Allow OneUptime On-Call in Do Not Disturb access.",
    place: CriticalAlertSettingsPlace.AndroidDoNotDisturbAccess,
    tone: "warning",
  };

/*
 * The app has the access, and the chosen alarm's own notification channel
 * may still not interrupt: the person changed that channel in the phone's
 * settings, and Android lets nobody else change it again.
 */
export const ANDROID_ALARM_MAY_NOT_OVERRIDE: CriticalAlertsPhoneNotice = {
  title: "This alarm may not override Do Not Disturb.",
  message:
    "On-call pages will not ring through it. Let this alarm override Do Not Disturb in its notification settings.",
  place: CriticalAlertSettingsPlace.AndroidAlarmChannel,
  tone: "warning",
};

/*
 * What it says when critical alerts are on and a page would still not ring
 * with the phone as it is now (pageAlarm.ts). The first line is what the
 * phone is set to, the second what a page does and the one thing to change.
 */
export const ANDROID_HELD_BACK_NOTICES: Readonly<
  Record<PageHeldBackBy, CriticalAlertsPhoneNotice>
> = {
  [PageHeldBackBy.NotificationsOff]: {
    title: "Notifications are off in Android settings.",
    message:
      "On-call pages do not reach this phone at all. Turn on notifications for OneUptime On-Call.",
    place: CriticalAlertSettingsPlace.AndroidNotifications,
    tone: "danger",
  },
  [PageHeldBackBy.ChannelOff]: {
    title: "Critical On-Call Alerts are off in Android settings.",
    message:
      "On-call pages do not show on this phone at all. Turn these notifications on.",
    place: CriticalAlertSettingsPlace.AndroidAlarmChannel,
    tone: "danger",
  },
  [PageHeldBackBy.ChannelSilent]: {
    title: "Critical On-Call Alerts are silent in Android settings.",
    message:
      "On-call pages only show on the screen. Give these notifications a sound.",
    place: CriticalAlertSettingsPlace.AndroidAlarmChannel,
    tone: "warning",
  },
  [PageHeldBackBy.NoSystemSound]: {
    title: "Your phone's notification sound is set to none.",
    message:
      "On-call pages play it, so they are silent. Pick another alarm sound in this app, or a notification sound on your phone.",
    place: CriticalAlertSettingsPlace.AndroidSound,
    tone: "warning",
  },
  [PageHeldBackBy.TotalSilence]: {
    title: "Do Not Disturb is set to total silence.",
    message:
      "Nothing makes a sound until it ends, on-call pages included. Let alarms through instead.",
    place: CriticalAlertSettingsPlace.AndroidDoNotDisturb,
    tone: "warning",
  },
  [PageHeldBackBy.SamsungMute]: {
    title: "This phone is on Mute.",
    message:
      "On Mute, a Samsung phone keeps on-call pages silent. For quiet, use Sound with Do not disturb: pages still ring.",
    place: CriticalAlertSettingsPlace.AndroidSound,
    tone: "warning",
  },
  [PageHeldBackBy.SamsungVibrate]: {
    title: "This phone is on Vibrate.",
    message:
      "On Vibrate, a Samsung phone only vibrates for a page. For quiet, use Sound with Do not disturb: pages still ring.",
    place: CriticalAlertSettingsPlace.AndroidSound,
    tone: "warning",
  },
  [PageHeldBackBy.AlarmsSilenced]: {
    title: "Do Not Disturb silences alarms on this phone.",
    message:
      "On-call pages ring as alarms, so one may stay silent. Allow alarms in Do Not Disturb, or in the Mode that is on.",
    place: CriticalAlertSettingsPlace.AndroidDoNotDisturb,
    tone: "warning",
  },
  [PageHeldBackBy.AlarmVolume]: {
    title: "Your alarm volume is at zero.",
    message:
      "On-call pages ring at that volume, so one may stay silent. Turn it up.",
    place: CriticalAlertSettingsPlace.AndroidSound,
    tone: "warning",
  },
};

/*
 * allowsCriticalAlerts has three answers, and the two that are not `true` need
 * different instructions:
 *
 *   false - iOS Settings has a Critical Alerts switch for this app and it is
 *           off: the responder declined the prompt or switched it off later.
 *           Settings is the place to send them.
 *   null  - iOS reports critical alerts as not supported, and Settings has no
 *           such switch at all. iOS adds it only once a build carrying Apple's
 *           entitlement has asked, so this is also an entitled build that has
 *           not asked yet - turning the setting on asks first. If it is still
 *           null after that, the build lacks the entitlement, as every App
 *           Store build up to 1.4.0 did. Pointing the responder at a Settings
 *           switch that does not exist is a dead end, so the reason names the
 *           app version instead.
 *
 * Notifications turned off for the app altogether outrank both: that is the
 * first switch the responder needs, and while it is off the app does not even
 * register this device for pushes.
 */
async function getIosCriticalAlertStatus(): Promise<CriticalAlertStatus> {
  const permissions: Notifications.NotificationPermissionsStatus =
    await Notifications.getPermissionsAsync();

  const allowsCriticalAlerts: boolean | null | undefined =
    permissions.ios?.allowsCriticalAlerts;

  if (allowsCriticalAlerts) {
    return {
      availability: CriticalAlertAvailability.Granted,
      reason: IOS_GRANTED_REASON,
    };
  }

  if (permissions.status === "denied") {
    return {
      availability: CriticalAlertAvailability.Denied,
      reason: IOS_NOTIFICATIONS_OFF_REASON,
      phoneNotice: IOS_NOTIFICATIONS_OFF_IN_SETTINGS,
    };
  }

  if (allowsCriticalAlerts === false) {
    return {
      availability: CriticalAlertAvailability.Denied,
      reason: IOS_DENIED_REASON,
      phoneNotice: IOS_CRITICAL_ALERTS_OFF_IN_SETTINGS,
    };
  }

  return {
    availability: CriticalAlertAvailability.Denied,
    reason: IOS_NOT_OFFERED_REASON,
    phoneNotice: IOS_CRITICAL_ALERTS_NOT_OFFERED,
  };
}

/*
 * Reading the page's sound also writes its channel, and that is what turns
 * the Do Not Disturb bypass on after the responder granted the access:
 * Android settles it when an app that holds the access writes the channel,
 * not when the access is granted.
 *
 * A responder who took the bypass away from the channel in system settings
 * is reported as denied, which is true, and sent there to give it back.
 */
async function getAndroidCriticalAlertStatus(
  sound: CriticalAlertSoundIdValue | undefined,
): Promise<CriticalAlertStatus> {
  const page: PageSound | null = await readPageSound(
    getCriticalAlertSoundOption(sound).channelId,
  );

  if (!page) {
    return {
      availability: CriticalAlertAvailability.Unsupported,
      reason: ANDROID_UNSUPPORTED_REASON,
    };
  }

  const heldBack: CriticalAlertsPhoneNotice | undefined = page.heldBackBy
    ? {
        ...ANDROID_HELD_BACK_NOTICES[page.heldBackBy],
        channelId: page.channelId,
      }
    : undefined;

  if (!page.bypassesDoNotDisturb) {
    // With notifications off nothing arrives at all: the first thing to say.
    if (page.heldBackBy === PageHeldBackBy.NotificationsOff) {
      return {
        availability: CriticalAlertAvailability.Denied,
        reason: ANDROID_NOTIFICATIONS_OFF_REASON,
        phoneNotice: heldBack,
      };
    }

    if (page.hasDoNotDisturbAccess) {
      return {
        availability: CriticalAlertAvailability.Denied,
        reason: ANDROID_ALARM_DENIED_REASON,
        phoneNotice: {
          ...ANDROID_ALARM_MAY_NOT_OVERRIDE,
          channelId: page.channelId,
        },
      };
    }

    return {
      availability: CriticalAlertAvailability.Denied,
      reason: ANDROID_DENIED_REASON,
      phoneNotice: ANDROID_CRITICAL_ALERTS_OFF_IN_SETTINGS,
    };
  }

  return {
    availability: CriticalAlertAvailability.Granted,
    reason: page.isSamsung ? SAMSUNG_GRANTED_REASON : ANDROID_GRANTED_REASON,
    phoneNotice: heldBack,
  };
}

export async function getCriticalAlertStatus(
  options: CriticalAlertStatusOptions = {},
): Promise<CriticalAlertStatus> {
  /*
   * Simulators report permissions that a real handset would not honour, and
   * there is no ringer to override on web.
   */
  if (
    !Device.isDevice ||
    (Platform.OS !== "ios" && Platform.OS !== "android")
  ) {
    return {
      availability: CriticalAlertAvailability.Unsupported,
      reason: UNSUPPORTED_REASON,
    };
  }

  try {
    if (Platform.OS === "ios") {
      return await getIosCriticalAlertStatus();
    }

    return await getAndroidCriticalAlertStatus(options.sound);
  } catch (error: unknown) {
    logger.warn(
      "[CriticalAlerts] Could not determine critical alert status:",
      error,
    );
    /*
     * Report "denied" rather than "granted" when the answer is unknown. The
     * cost of being wrong in this direction is a responder who is told to
     * check a setting that was already fine; the other direction is a
     * responder told their phone will wake them when it will not. Marked
     * uncertain, so nothing tells the server pages should stop ringing
     * through on the strength of it.
     */
    return {
      availability: CriticalAlertAvailability.Denied,
      reason: Platform.OS === "ios" ? IOS_DENIED_REASON : ANDROID_DENIED_REASON,
      isUncertain: true,
    };
  }
}

/*
 * Ask for the capability, then report what the OS decided.
 *
 * iOS can be asked in-app: requesting the critical-alert permission shows the
 * system prompt (once - after that the request resolves immediately with
 * whatever the user chose the first time, which is why the caller is sent to
 * Settings on a denial). A build without Apple's entitlement gets no prompt at
 * all: iOS drops the option from the request without an error, and the status
 * read back afterwards says the app version is what is missing.
 *
 * Android cannot be asked in-app at all. What is missing - Do Not Disturb
 * access, as a rule - is given only on a system settings screen, so the best
 * available move is to open that screen; the return value here is the state
 * BEFORE the user acts on it, and the caller re-checks when the app comes
 * back to the foreground.
 */
export async function requestCriticalAlertPermission(
  options: CriticalAlertStatusOptions = {},
): Promise<CriticalAlertStatus> {
  if (
    !Device.isDevice ||
    (Platform.OS !== "ios" && Platform.OS !== "android")
  ) {
    return {
      availability: CriticalAlertAvailability.Unsupported,
      reason: UNSUPPORTED_REASON,
    };
  }

  if (Platform.OS === "ios") {
    try {
      await Notifications.requestPermissionsAsync({
        ios: {
          allowAlert: true,
          allowBadge: true,
          allowSound: true,
          allowCriticalAlerts: true,
        },
      });
    } catch (error: unknown) {
      logger.warn(
        "[CriticalAlerts] Requesting the iOS critical alert permission failed:",
        error,
      );
    }

    return getCriticalAlertStatus(options);
  }

  const status: CriticalAlertStatus = await getCriticalAlertStatus(options);

  if (status.availability === CriticalAlertAvailability.Denied) {
    const missing: CriticalAlertsPhoneNotice =
      status.phoneNotice ?? ANDROID_CRITICAL_ALERTS_OFF_IN_SETTINGS;

    await openCriticalAlertSettings(missing.place, missing.channelId);
  }

  return status;
}

/*
 * The words of the button that opens a place in the phone's settings, or
 * none for the App Store, which the app does not open: Settings' footnote
 * under Critical On-Call Alerts, the Alarm Sound screen and the first steps
 * (GetReadyScreen) say the same.
 */
export function getPhoneSettingsActionLabel(
  place: CriticalAlertSettingsPlace,
): string | undefined {
  switch (place) {
    case CriticalAlertSettingsPlace.IosAppSettings:
      return "Open iOS Settings";
    case CriticalAlertSettingsPlace.AndroidDoNotDisturbAccess:
      return "Open Do Not Disturb access";
    case CriticalAlertSettingsPlace.AndroidDoNotDisturb:
      return "Open Do Not Disturb";
    case CriticalAlertSettingsPlace.AndroidNotifications:
    case CriticalAlertSettingsPlace.AndroidAlarmChannel:
      return "Open Notification Settings";
    case CriticalAlertSettingsPlace.AndroidSound:
      return "Open Sound Settings";
    case CriticalAlertSettingsPlace.AppStore:
      return undefined;
  }
}

/*
 * Android's own names for those places (android.provider.Settings). They are
 * opened by intent because the app's page in the phone's settings, which is
 * all Linking.openSettings() opens, holds none of these switches itself.
 */
const ANDROID_SETTINGS_PAGES: Partial<
  Record<CriticalAlertSettingsPlace, string>
> = {
  [CriticalAlertSettingsPlace.AndroidDoNotDisturbAccess]:
    "android.settings.NOTIFICATION_POLICY_ACCESS_SETTINGS",
  [CriticalAlertSettingsPlace.AndroidDoNotDisturb]:
    "android.settings.ZEN_MODE_PRIORITY_SETTINGS",
  [CriticalAlertSettingsPlace.AndroidNotifications]:
    "android.settings.APP_NOTIFICATION_SETTINGS",
  [CriticalAlertSettingsPlace.AndroidAlarmChannel]:
    "android.settings.CHANNEL_NOTIFICATION_SETTINGS",
  [CriticalAlertSettingsPlace.AndroidSound]: "android.settings.SOUND_SETTINGS",
};

/*
 * Open the place in the phone's settings that a phoneNotice names: this app's
 * page in iOS Settings, where its Notifications and Critical Alerts switches
 * are, or the page of Android's settings. The App Store is not opened for the
 * responder.
 *
 * Never throws. A phone that has no such page - some makers leave one out -
 * opens the app's own page instead, at least one tap from the right place,
 * and leaves the words to say where.
 */
export async function openCriticalAlertSettings(
  place: CriticalAlertSettingsPlace,
  channelId?: string,
): Promise<void> {
  if (place === CriticalAlertSettingsPlace.AppStore) {
    return;
  }

  const page: string | undefined = ANDROID_SETTINGS_PAGES[place];

  if (page) {
    if (Platform.OS !== "android") {
      return;
    }

    try {
      await Linking.sendIntent(page, [
        // What the pages of an app and of a channel ask for; the others ignore it.
        {
          key: "android.provider.extra.APP_PACKAGE",
          value: Constants.expoConfig?.android?.package ?? "",
        },
        { key: "android.provider.extra.CHANNEL_ID", value: channelId ?? "" },
      ]);
      return;
    } catch (error: unknown) {
      logger.warn(`[CriticalAlerts] Could not open ${page}:`, error);
    }
  }

  try {
    await Linking.openSettings();
  } catch (error: unknown) {
    logger.warn("[CriticalAlerts] Could not open the app's settings:", error);
  }
}
