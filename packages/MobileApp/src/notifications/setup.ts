import * as Notifications from "expo-notifications";
import type { ExpoPushToken } from "expo-notifications";
import * as Device from "expo-device";
import Constants from "expo-constants";
import { Platform } from "react-native";
import {
  PermissionStatus,
  requireOptionalNativeModule,
} from "expo-modules-core";
import { NOTIFICATION_CHANNELS } from "./channels";
import { preparePageAlarm } from "./pageAlarm";
import { NOTIFICATION_CATEGORIES, RETIRED_CATEGORIES } from "./categories";
import { registerUnifiedPush, usesUnifiedPush } from "./unifiedPush";
import logger from "../utils/logger";

export const FOREGROUND_NOTIFICATIONS_MODULE_NAME: string =
  "OneUptimeForegroundNotifications";

/*
 * A notification that arrives while the app is open is shown. No page waits
 * for this app's JavaScript to say so: an Android phone has drawn a push
 * before it asks (modules/page-alarm), and on an iPhone
 * modules/foreground-notifications answers. iOS takes one answer, so none is
 * given here in a build that has that module.
 */
if (!requireOptionalNativeModule(FOREGROUND_NOTIFICATIONS_MODULE_NAME)) {
  Notifications.setNotificationHandler({
    handleNotification: async () => {
      return {
        shouldShowAlert: true,
        shouldPlaySound: true,
        shouldSetBadge: true,
        shouldShowBanner: true,
        shouldShowList: true,
      };
    },
  });
}

export async function setupNotificationChannels(): Promise<void> {
  if (Platform.OS !== "android") {
    return;
  }

  /*
   * Created on every launch, not only the first. Android treats this as a
   * no-op for a channel that already exists, and a responder who cleared the
   * app's data or restored to a new phone otherwise ends up with the server
   * naming channels that are not there - which does not error, it just
   * delivers the page with default settings.
   */
  try {
    await preparePageAlarm();
  } catch (error: unknown) {
    logger.error(
      "[PushNotifications] Failed to create the alarm channels:",
      error,
    );
  }

  for (const { id, channel } of NOTIFICATION_CHANNELS) {
    try {
      await Notifications.setNotificationChannelAsync(id, channel);
    } catch (error: unknown) {
      logger.error(
        `[PushNotifications] Failed to create notification channel ${id}:`,
        error,
      );
    }
  }
}

/*
 * Acknowledge and Escalate under a responder's page, "I've seen it" under
 * an observer's (categories.ts). Set on every launch, like the channels: a
 * phone restored from a backup, or a reinstall, has none until the app
 * says. One the phone refuses leaves the other in place.
 */
export async function setupNotificationCategories(): Promise<void> {
  for (const { identifier, actions } of NOTIFICATION_CATEGORIES) {
    try {
      await Notifications.setNotificationCategoryAsync(identifier, [
        ...actions,
      ]);
    } catch (error: unknown) {
      logger.error(
        `[PushNotifications] Failed to set notification category ${identifier}:`,
        error,
      );
    }
  }

  for (const category of RETIRED_CATEGORIES) {
    try {
      await Notifications.deleteNotificationCategoryAsync(category);
    } catch {
      // Not there, or not removable here: no server names it either way.
    }
  }
}

export interface PushTokenRequestOptions {
  /*
   * Ask for notification permission when it has not been granted. The app
   * asks when it starts; when it only comes back from the background it
   * registers again without asking, so switching back to the app never
   * brings the prompt back. A permission granted in the system settings in
   * the meantime is still picked up.
   */
  askForPermission?: boolean | undefined;
}

// Whether the app may show notifications, once the person has been asked.
async function requestPermissions(
  options: PushTokenRequestOptions,
): Promise<boolean> {
  const { status: existingStatus } = await Notifications.getPermissionsAsync();
  let finalStatus: PermissionStatus = existingStatus;

  if (existingStatus !== "granted" && options.askForPermission === false) {
    logger.info(
      "[PushNotifications] Push notification permission not granted - not asking again until the app starts",
    );
    return false;
  }

  if (existingStatus !== "granted") {
    const { status } = await Notifications.requestPermissionsAsync({
      ios: {
        allowAlert: true,
        allowBadge: true,
        allowSound: true,
        allowCriticalAlerts: true,
      },
    });
    finalStatus = status;
  }

  if (finalStatus !== "granted") {
    logger.warn(
      "[PushNotifications] Push notification permission not granted:",
      finalStatus,
    );
    return false;
  }

  return true;
}

/*
 * The token the server sends this phone's pushes with: from its push app where
 * one delivers them (unifiedPush.ts), and from Expo everywhere else.
 */
export async function requestPermissionsAndGetToken(
  options: PushTokenRequestOptions = {},
): Promise<string | null> {
  if (await usesUnifiedPush()) {
    return (await requestPermissions(options))
      ? await registerUnifiedPush(options.askForPermission !== false)
      : null;
  }

  if (!Device.isDevice) {
    logger.warn(
      "[PushNotifications] Not a physical device — skipping push token registration",
    );
    return null;
  }

  if (!(await requestPermissions(options))) {
    return null;
  }

  const projectId: string | undefined =
    Constants.expoConfig?.extra?.eas?.projectId ??
    Constants.easConfig?.projectId;

  if (!projectId) {
    logger.warn(
      "[PushNotifications] EAS project ID not found — cannot register for push notifications",
    );
    return null;
  }

  try {
    logger.info(
      `[PushNotifications] Requesting Expo push token with projectId: ${projectId}`,
    );

    const tokenData: ExpoPushToken = await Notifications.getExpoPushTokenAsync({
      projectId,
    });

    /*
     * The token itself is deliberately NOT in this message. It is the address
     * that pages this responder's handset, so anything holding it can deliver
     * a notification that looks exactly like a OneUptime page - and on Android
     * any app with READ_LOGS on a rooted or developer handset can read the
     * device log. Logger output also travels: into bug reports the responder
     * files, and into crash-reporter breadcrumbs. The diagnostic that matters
     * here is that a token was obtained AT ALL, since the failure this line
     * helps debug is the empty/absent one; the credential adds nothing to it.
     */
    logger.info("[PushNotifications] Successfully obtained push token");

    return tokenData.data;
  } catch (error: unknown) {
    logger.error("[PushNotifications] Failed to get push token:", error);
    return null;
  }
}
