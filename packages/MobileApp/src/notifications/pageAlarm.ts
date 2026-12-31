import { requireOptionalNativeModule } from "expo-modules-core";

/*
 * How a critical page sounds on Android: the app's own native module
 * (modules/page-alarm) plays it as an alarm, at the phone's alarm volume.
 *
 * It is native because it has to work without JavaScript: a page that arrives
 * while the app is closed is drawn before any of the app's code runs. What is
 * left for JavaScript is to have the channels made when the app starts, and
 * to tell the person whether a page would ring on their phone as it is now.
 *
 * There is no such module on iOS or the web, and none of its functions does
 * anything there.
 */

/** The module's name, as modules/page-alarm registers it. */
export const PAGE_ALARM_MODULE_NAME: string = "OneUptimePageAlarm";

/** The event it sends when the phone's sound mode, alarm volume or Do Not Disturb changes. */
export const PHONE_CHANGE_EVENT: string = "phoneChange";

/** What keeps a critical page from ringing (HeldBackBy in AlarmRules.kt). */
export enum PageHeldBackBy {
  // Notifications are off for the whole app.
  NotificationsOff = "notifications-off",
  // The alarm sound's notification channel is off.
  ChannelOff = "channel-off",
  // The channel is on, and the person set it to silent.
  ChannelSilent = "channel-silent",
  // It plays the phone's notification sound, and that is set to none.
  NoSystemSound = "no-system-sound",
  // Do Not Disturb lets nothing through, alarms included.
  TotalSilence = "total-silence",
  // Samsung plays no notification sound on Mute or on Vibrate.
  SamsungMute = "samsung-mute",
  SamsungVibrate = "samsung-vibrate",
  // Do Not Disturb is on, and set to silence alarms.
  AlarmsSilenced = "alarms-silenced",
  AlarmVolume = "alarm-volume",
}

export interface PageSound {
  // The channel this phone plays the page on.
  channelId: string;
  // Whether that channel may interrupt Do Not Disturb.
  bypassesDoNotDisturb: boolean;
  /*
   * Whether the app has Do Not Disturb access. With it, a channel that still
   * may not interrupt is one the person changed in the phone's settings:
   * Android lets only them change it again.
   */
  hasDoNotDisturbAccess: boolean;
  // Null when a page would ring now.
  heldBackBy: PageHeldBackBy | null;
  isSamsung: boolean;
}

interface NativeSubscription {
  remove: () => void;
}

interface PageAlarmNativeModule {
  prepareChannels: () => Promise<void>;
  readPageSound: (criticalChannelId: string) => Promise<PageSound | null>;
  readRingsUntilAnswered: () => Promise<boolean | null>;
  setRingsUntilAnswered: (isOn: boolean) => Promise<void>;
  appIsUsed: () => Promise<void>;
  addListener: (eventName: string, listener: () => void) => NativeSubscription;
}

const nativeModule: PageAlarmNativeModule | null =
  requireOptionalNativeModule<PageAlarmNativeModule>(PAGE_ALARM_MODULE_NAME);

/** Makes the channels critical pages ring on, or brings them up to date. */
export async function preparePageAlarm(): Promise<void> {
  await nativeModule?.prepareChannels();
}

/*
 * What a critical page would do on this phone now, for the channel the server
 * names (channels.ts). Null where there is no such thing: outside Android,
 * and on Android 7, which has no channels.
 */
export async function readPageSound(
  criticalChannelId: string,
): Promise<PageSound | null> {
  return (await nativeModule?.readPageSound(criticalChannelId)) ?? null;
}

/*
 * Whether a critical page rings on this phone until somebody answers it,
 * instead of once. The native module keeps the choice, since a page that
 * arrives while the app is closed has to find it. Null where there is no
 * such choice: outside Android, and on Android 7.
 */
export async function readRingsUntilAnswered(): Promise<boolean | null> {
  return (await nativeModule?.readRingsUntilAnswered()) ?? null;
}

export async function saveRingsUntilAnswered(isOn: boolean): Promise<void> {
  await nativeModule?.setRingsUntilAnswered(isOn);
}

/*
 * Somebody opened the app, touched it or typed in it (auth/userActivity).
 * That answers a page which still rings: it goes quiet, and stays in the
 * notification shade.
 */
export async function noteAppIsUsed(): Promise<void> {
  await nativeModule?.appIsUsed();
}

/*
 * Calls the listener when what readPageSound says may have changed while the
 * app is open. Returns how to stop.
 */
export function onPhoneChange(listener: () => void): () => void {
  const subscription: NativeSubscription | undefined =
    nativeModule?.addListener(PHONE_CHANGE_EVENT, listener);

  return (): void => {
    subscription?.remove();
  };
}
