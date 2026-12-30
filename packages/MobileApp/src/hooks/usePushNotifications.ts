import React, { useEffect, useRef, useState } from "react";
import { AppState, AppStateStatus, Platform } from "react-native";
import { type Subscription } from "expo-notifications";
import * as Notifications from "expo-notifications";
import AsyncStorage from "@react-native-async-storage/async-storage";
import {
  setupNotificationChannels,
  setupNotificationCategories,
  requestPermissionsAndGetToken,
} from "../notifications/setup";
import {
  setNavigationRef,
  handleNotificationResponse,
} from "../notifications/handlers";
import {
  registerPushDevice,
  type RegisteredPushDevice,
} from "../api/pushDevice";
import {
  readCriticalAlerts,
  reportCriticalAlerts,
  type CriticalAlertsReading,
} from "../notifications/criticalAlertsReport";
import { useAuth } from "./useAuth";
import { useProject } from "./useProject";
import {
  getPreviousPushTokenToReport,
  previousPushTokenReported,
  PUSH_TOKEN_KEY,
} from "./pushTokenUtils";
import {
  getCriticalAlertSound,
  getCriticalAlertVolume,
} from "../storage/preferences";
import type { CriticalAlertSoundIdValue } from "../notifications/criticalAlertSounds";
import { refreshForPush } from "../notifications/pushRefresh";
import {
  getPushTransportPreference,
  obtainUnifiedPushToken,
  subscribeUnifiedPushMessages,
  type PushTransportPreference,
  type UnifiedPushEnvelope,
} from "../notifications/unifiedPush";
import { queryClient } from "../api/queryClient";
import logger from "../utils/logger";

const RETRY_DELAY_MS: number = 5000;
const MAX_RETRIES: number = 3;

/*
 * The least time between a registration and one brought on by coming back to
 * the app. Switching between apps every few seconds registers once, not once
 * a switch (a request per project each time). It costs a phone Expo said was
 * gone nothing: the registration it needs is the first after the mark, and a
 * mark minutes after a registration renewed the token is not one another
 * registration would undo.
 */
export const FOREGROUND_REGISTRATION_INTERVAL_MS: number = 5 * 60 * 1000;

/*
 * Registering again on request: the first steps' "Allow notifications"
 * (screens/GetReadyScreen.tsx) asks for the permission, and a phone that
 * has just been allowed registers at once - asking again where it has
 * not, as starting the app does - rather than at the next start or return.
 */
type RegistrationListener = () => void;

const registrationListeners: Set<RegistrationListener> =
  new Set<RegistrationListener>();

/*
 * While the first-run Get Ready onboarding flow is opening or active, avoid
 * popping the raw OS notification permission dialog over the explanation screen;
 * tapping "Allow notifications" calls requestPushRegistration() which clears
 * this deferral immediately.
 */
let firstRunPushPromptDeferred: boolean = false;

export function setFirstRunPushPromptDeferred(deferred: boolean): void {
  firstRunPushPromptDeferred = deferred;
}

export function requestPushRegistration(): void {
  firstRunPushPromptDeferred = false;
  for (const listener of Array.from(registrationListeners)) {
    listener();
  }
}

export function usePushNotifications(navigationRef: unknown): void {
  const { isAuthenticated }: { isAuthenticated: boolean } = useAuth();
  const { projectList }: { projectList: Array<{ _id: string }> } = useProject();
  const responseListenerRef: React.RefObject<Subscription | null> =
    useRef<Subscription | null>(null);
  const receivedListenerRef: React.RefObject<Subscription | null> =
    useRef<Subscription | null>(null);

  // Set up channels and categories on mount
  useEffect((): void => {
    if (Platform.OS === "web") {
      return;
    }
    setupNotificationChannels();
    setupNotificationCategories();
  }, []);

  // Set navigation ref for deep linking
  useEffect((): void => {
    if (navigationRef) {
      setNavigationRef(navigationRef);
    }
  }, [navigationRef]);

  /*
   * How many times the app has come back from the background. Registration
   * below runs again each time, not only when the app starts: opening the
   * app is what the server and OneUptime's pages tell a person to do when
   * this phone stopped receiving notifications (Expo said its push token was
   * gone), because registering asks Expo for the token again - which renews
   * it - and the server then verifies the phone again with its rules. A
   * phone that was only ever brought back from the background would
   * otherwise stay silent until the app was next started from scratch.
   *
   * Only a return from the background counts. iOS also passes through
   * "inactive" for a Face ID prompt or Control Center, and none of those
   * left the app.
   */
  const [returnsToForeground, setReturnsToForeground] = useState<number>(0);

  // Registrations asked for (requestPushRegistration): each registers again.
  const [registrationRequests, setRegistrationRequests] = useState<number>(0);

  useEffect((): (() => void) => {
    const listener: RegistrationListener = (): void => {
      setRegistrationRequests((count: number): number => {
        return count + 1;
      });
    };

    registrationListeners.add(listener);

    return (): void => {
      registrationListeners.delete(listener);
    };
  }, []);

  // When a registration last started (Date.now()), 0 before the first.
  const lastRegistrationStartedAtRef: React.MutableRefObject<number> =
    useRef<number>(0);

  // Signed in, as the listener below reads it when the app comes back.
  const isAuthenticatedRef: React.MutableRefObject<boolean> =
    useRef<boolean>(isAuthenticated);
  isAuthenticatedRef.current = isAuthenticated;

  /*
   * The returns the registration below has seen, to tell a registration
   * brought on by a return apart from one brought on by signing in or by the
   * projects loading.
   */
  const handledReturnsRef: React.MutableRefObject<number> = useRef<number>(0);

  useEffect((): (() => void) | undefined => {
    if (Platform.OS === "web") {
      return undefined;
    }

    let wasInBackground: boolean = AppState.currentState === "background";

    const subscription: { remove: () => void } = AppState.addEventListener(
      "change",
      (nextState: AppStateStatus): void => {
        if (nextState === "background") {
          wasInBackground = true;
          return;
        }

        if (nextState !== "active" || !wasInBackground) {
          return;
        }

        wasInBackground = false;

        if (
          Date.now() - lastRegistrationStartedAtRef.current <
          FOREGROUND_REGISTRATION_INTERVAL_MS
        ) {
          /*
           * Too soon to register again, but not to say what changed while
           * the app was away: critical alerts turned off or back on in iOS
           * Settings, Do Not Disturb access taken away on Android. Only a
           * change is sent (reportCriticalAlerts), so switching between apps
           * sends nothing. A registration says it anyway, below.
           */
          if (isAuthenticatedRef.current) {
            void reportCriticalAlerts();
          }
          return;
        }

        setReturnsToForeground((count: number): number => {
          return count + 1;
        });
      },
    );

    return (): void => {
      subscription.remove();
    };
  }, []);

  // Register push token when authenticated and projects loaded
  useEffect((): (() => void) | undefined => {
    /*
     * Counted before the checks below: a return while signed out - to a
     * browser for single sign-on, or to a mail app for a code - is handled
     * then, so the sign-in that follows registers as a sign-in does.
     */
    const isReturnToForeground: boolean =
      returnsToForeground !== handledReturnsRef.current;
    handledReturnsRef.current = returnsToForeground;

    if (Platform.OS === "web" || !isAuthenticated || projectList.length === 0) {
      return undefined;
    }

    let cancelled: boolean = false;

    /*
     * Starting the app, signing in and the projects loading ask for
     * notification permission and retry a token that is not there yet, as
     * they always did. Coming back to the app does neither
     * (requestPermissionsAndGetToken): a switch back must never bring the
     * prompt back, and the next return tries again.
     */
    const askForPermission: boolean =
      !isReturnToForeground && !firstRunPushPromptDeferred;
    const maxAttempts: number = isReturnToForeground ? 1 : MAX_RETRIES;

    const register: () => Promise<void> = async (): Promise<void> => {
      lastRegistrationStartedAtRef.current = Date.now();

      let token: string | null = null;
      let resolvedDeviceType: "unifiedpush" | undefined = undefined;
      const transportPreference: PushTransportPreference =
        Platform.OS === "android" ? await getPushTransportPreference() : "expo";

      if (Platform.OS === "android" && transportPreference === "unifiedpush") {
        token = await obtainUnifiedPushToken();
        if (token) {
          resolvedDeviceType = "unifiedpush";
        }
      }

      if (!token && transportPreference !== "unifiedpush") {
        let attempt: number = 0;

        // Retry obtaining the push token
        while (!token && attempt < maxAttempts && !cancelled) {
          token = await requestPermissionsAndGetToken({
            askForPermission: askForPermission,
          });
          if (!token && !cancelled) {
            attempt++;
            if (attempt < maxAttempts) {
              logger.warn(
                `[PushNotifications] Push token not available, retrying in ${RETRY_DELAY_MS}ms (attempt ${attempt}/${maxAttempts})`,
              );
              await new Promise<void>((resolve: () => void): void => {
                setTimeout(resolve, RETRY_DELAY_MS);
              });
            }
          }
        }
      }

      /*
       * On de-Googled Android handsets without Google Play Services / FCM,
       * Expo cannot issue a token. Automatically fall back to an installed
       * UnifiedPush distributor (for example self-hosted ntfy or NextPush).
       */
      if (
        !token &&
        !cancelled &&
        Platform.OS === "android" &&
        transportPreference === "auto"
      ) {
        const unifiedPushToken: string | null = await obtainUnifiedPushToken();
        if (unifiedPushToken) {
          token = unifiedPushToken;
          resolvedDeviceType = "unifiedpush";
        }
      }

      if (!token || cancelled) {
        if (!token) {
          logger.warn(
            isReturnToForeground
              ? "[PushNotifications] No push token on coming back to the app — the device is registered again when one is available"
              : "[PushNotifications] Could not obtain push token after all retries — device will not be registered",
          );

          /*
           * The phone may still have the token it registered before: what
           * changed while the app was away is told with that one, as a
           * return too soon to register again tells it.
           */
          if (!cancelled) {
            await reportCriticalAlerts();
          }
        }
        return;
      }

      /*
       * The token this app had before, when Expo gave it a new one on a
       * phone where the app kept its data (set up from a backup of the old
       * phone): each project moves the device registered with the old token,
       * and its rules, to the new one. Read before the new token is stored.
       */
      const previousToken: string | null =
        await getPreviousPushTokenToReport(token);

      await AsyncStorage.setItem(PUSH_TOKEN_KEY, token);

      /*
       * Carried into every registration below. Each project gets its own device
       * row, and a row created without this defaults to off - so without it a
       * responder who had critical alerts on would silently lose the override
       * for any project they joined after switching it on, and for every
       * project at all after a reinstall issued a new push token.
       *
       * What the phone will really do, not only the switch: on while the
       * responder has it on AND the phone's system allows it. A device the
       * phone already has takes it too, so the Dashboard says what the phone
       * does, and a test from there goes as what a page would.
       */
      const criticalAlerts: CriticalAlertsReading = await readCriticalAlerts();

      /*
       * Left out when the OS could not be asked: a device the phone already
       * has keeps what it holds, and a new one starts off, as before.
       */
      const isCriticalAlertEnabled: boolean | undefined =
        criticalAlerts.isCertain ? criticalAlerts.isEffective : undefined;

      // And so are the alarm and volume chosen for those pages.
      const criticalAlertSound: CriticalAlertSoundIdValue =
        await getCriticalAlertSound();
      const criticalAlertVolume: number = await getCriticalAlertVolume();

      // Whether every project was told; until then the old token is told again.
      let everyProjectRegistered: boolean = true;

      /*
       * Whether every project's device now holds isCriticalAlertEnabled, as
       * the server answered. An older server does not answer it, and keeps
       * what a device it already had was created with.
       */
      let isHeldByEveryProject: boolean = true;

      // Register with each project
      for (const project of projectList) {
        if (cancelled) {
          everyProjectRegistered = false;
          break;
        }
        try {
          const registered: RegisteredPushDevice | undefined =
            await registerPushDevice({
              deviceToken: token,
              projectId: project._id,
              ...(resolvedDeviceType ? { deviceType: resolvedDeviceType } : {}),
              ...(isCriticalAlertEnabled !== undefined
                ? { isCriticalAlertEnabled: isCriticalAlertEnabled }
                : {}),
              criticalAlertSound: criticalAlertSound,
              criticalAlertVolume: criticalAlertVolume,
              ...(previousToken ? { previousDeviceToken: previousToken } : {}),
            });

          if (
            isCriticalAlertEnabled === undefined ||
            registered?.isCriticalAlertEnabled !== isCriticalAlertEnabled
          ) {
            isHeldByEveryProject = false;
          }
        } catch (error: unknown) {
          everyProjectRegistered = false;
          logger.warn(
            `[PushNotifications] Failed to register device for project ${project._id}:`,
            error,
          );
        }
      }

      if (previousToken && everyProjectRegistered) {
        await previousPushTokenReported();
      }

      if (cancelled) {
        return;
      }

      /*
       * Every device of this phone now holds what it will do - when the
       * server said so for each project, and that is still so (the switch
       * may have moved meanwhile). Otherwise the server is told outright,
       * through the route that writes every device of the phone at once -
       * once the OS answers (reportCriticalAlerts reads it again).
       */
      await reportCriticalAlerts(
        everyProjectRegistered && isHeldByEveryProject
          ? { serverHolds: isCriticalAlertEnabled }
          : { force: true },
      );
    };

    register().catch((error: unknown): void => {
      logger.error(
        "[PushNotifications] Unexpected error during push registration:",
        error,
      );
    });

    return (): void => {
      cancelled = true;
    };
  }, [isAuthenticated, projectList, returnsToForeground, registrationRequests]);

  // Set up notification listeners
  useEffect((): (() => void) | undefined => {
    // Expo's native notification APIs are unavailable in the browser preview.
    if (Platform.OS === "web") {
      return undefined;
    }
    /*
     * A push that arrives with the app open: what it is about - a new
     * incident paging this phone, an incident resolved - is refreshed here,
     * so the badge and the lists count it now rather than at their next timer
     * (notifications/pushRefresh). It is shown without this
     * (notifications/setup.ts).
     */
    receivedListenerRef.current = Notifications.addNotificationReceivedListener(
      (notification: Notifications.Notification): void => {
        refreshForPush(queryClient, notification.request.content.data);
      },
    );

    /*
     * A tap on a push that arrived while the app was away: iOS told the app
     * nothing when it arrived, so this is the first the app hears of it.
     */
    responseListenerRef.current =
      Notifications.addNotificationResponseReceivedListener(
        (response: Notifications.NotificationResponse): void => {
          refreshForPush(
            queryClient,
            response.notification.request.content.data,
          );
          handleNotificationResponse(response);
        },
      );

    // Handle cold-start: check if app was opened via notification
    Notifications.getLastNotificationResponseAsync().then(
      (response: Notifications.NotificationResponse | null): void => {
        if (response) {
          handleNotificationResponse(response);
        }
      },
    );

    const unifiedPushSub: { remove: () => void } | null =
      Platform.OS === "android"
        ? subscribeUnifiedPushMessages(
            (envelope: UnifiedPushEnvelope): void => {
              refreshForPush(queryClient, envelope.data);
            },
          )
        : null;

    return (): void => {
      if (receivedListenerRef.current) {
        receivedListenerRef.current.remove();
      }
      if (responseListenerRef.current) {
        responseListenerRef.current.remove();
      }
      if (unifiedPushSub) {
        unifiedPushSub.remove();
      }
    };
  }, []);
}
