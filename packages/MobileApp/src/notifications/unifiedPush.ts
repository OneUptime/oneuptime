import Constants from "expo-constants";
import { requireOptionalNativeModule } from "expo-modules-core";

/*
 * Pages on an Android phone without Google: a push app the person installs,
 * such as ntfy, delivers them instead of Google's push service. That is
 * UnifiedPush (https://unifiedpush.org).
 *
 * The app's own native module (modules/unified-push) registers the phone with
 * the push app and shows the pages, which has to work while the app is closed.
 * What is left for JavaScript is to say which way this phone is paged and to
 * give the server its token.
 *
 * There is no such module on iOS or the web, and none of its functions does
 * anything there.
 */

/** The module's name, as modules/unified-push registers it. */
export const UNIFIED_PUSH_MODULE_NAME: string = "OneUptimeUnifiedPush";

/** The event it sends when the push app no longer delivers to this phone. */
export const REGISTRATION_LOST_EVENT: string = "registrationLost";

interface NativeSubscription {
  remove: () => void;
}

interface UnifiedPushNativeModule {
  hasGooglePush: () => Promise<boolean>;
  hasPushApp: () => Promise<boolean>;
  register: (mayAsk: boolean) => Promise<string | null>;
  unregister: () => Promise<void>;
  addListener: (eventName: string, listener: () => void) => NativeSubscription;
}

const nativeModule: UnifiedPushNativeModule | null =
  requireOptionalNativeModule<UnifiedPushNativeModule>(
    UNIFIED_PUSH_MODULE_NAME,
  );

/*
 * Whether a push app delivers this phone's pages: always in the build for
 * phones without Google (app.config.js), and in any other build on a phone
 * that has no Google push service.
 */
export async function usesUnifiedPush(): Promise<boolean> {
  if (!nativeModule) {
    return false;
  }

  return (
    Constants.expoConfig?.extra?.["unifiedPushPreferred"] === true ||
    !(await nativeModule.hasGooglePush())
  );
}

/** Whether pages need a push app on this phone, and there is none. */
export async function isPushAppMissing(): Promise<boolean> {
  return (await usesUnifiedPush()) && !(await nativeModule?.hasPushApp());
}

/*
 * Registers this phone with its push app, and returns the token the server
 * pages it with: null without a push app, or when it does not answer. With
 * more than one, `mayAsk` has the person choose.
 */
export async function registerUnifiedPush(
  mayAsk: boolean,
): Promise<string | null> {
  return (await nativeModule?.register(mayAsk)) ?? null;
}

export async function unregisterUnifiedPush(): Promise<void> {
  await nativeModule?.unregister();
}

/*
 * Calls the listener when the push app has ended this phone's registration, or
 * is gone: the phone has to register again. Returns how to stop.
 */
export function onUnifiedPushRegistrationLost(
  listener: () => void,
): () => void {
  const subscription: NativeSubscription | undefined =
    nativeModule?.addListener(REGISTRATION_LOST_EVENT, listener);

  return (): void => {
    subscription?.remove();
  };
}
