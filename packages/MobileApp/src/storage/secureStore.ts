import AsyncStorage from "@react-native-async-storage/async-storage";
import * as SecureStore from "expo-secure-store";
import { Platform } from "react-native";

const SECURE_STORE_OPTIONS: SecureStore.SecureStoreOptions = {
  keychainAccessible: SecureStore.AFTER_FIRST_UNLOCK_THIS_DEVICE_ONLY,
};

/*
 * Every secret the app keeps. One that is not named here cannot be stored, so
 * a new install (below) leaves none of a previous one's behind.
 */
export const SECURE_ITEM_KEYS: {
  readonly TOKENS: "com.oneuptime.oncall.tokens";
  readonly SSO_TOKENS: "oneuptime_sso_tokens";
  readonly GLOBAL_SSO_TOKEN: "oneuptime_global_sso_token";
  readonly SSO_HAND_OFF: "oneuptime_sso_hand_off";
} = {
  TOKENS: "com.oneuptime.oncall.tokens",
  SSO_TOKENS: "oneuptime_sso_tokens",
  GLOBAL_SSO_TOKEN: "oneuptime_global_sso_token",
  SSO_HAND_OFF: "oneuptime_sso_hand_off",
} as const;

export type SecureItemKey =
  (typeof SECURE_ITEM_KEYS)[keyof typeof SECURE_ITEM_KEYS];

// Says that this install has started before.
export const INSTALLED_KEY: string = "oneuptime_installed";

let previousInstallForgotten: Promise<void> | null = null;

async function forgetPreviousInstall(): Promise<void> {
  // Android removes both storages with the app.
  if (Platform.OS !== "ios") {
    return;
  }

  try {
    const keys: ReadonlyArray<string> = await AsyncStorage.getAllKeys();

    if (keys.includes(INSTALLED_KEY)) {
      return;
    }

    if (keys.length === 0) {
      for (const key of Object.values(SECURE_ITEM_KEYS)) {
        await SecureStore.deleteItemAsync(key, SECURE_STORE_OPTIONS);
      }
    }

    await AsyncStorage.setItem(INSTALLED_KEY, "true");
  } catch {
    /*
     * Storage that cannot be read, as before the phone's first unlock, says
     * nothing about the install: keep the sign-in, and look again next launch.
     */
  }
}

/*
 * iOS keeps the Keychain when the app is deleted, and nothing else of it. An
 * app installed again would open signed in, without the server it was signed
 * in to or its Face ID lock. So the first launch of an install, the one that
 * finds AsyncStorage empty, forgets the secrets of the one before. An app
 * that was updated has something in AsyncStorage, and keeps its sign-in.
 *
 * Decided once, as the app starts (index.ts), before anything else writes to
 * AsyncStorage; every read and write of a secret waits for it.
 */
export function forgetPreviousInstallSecrets(): Promise<void> {
  if (!previousInstallForgotten) {
    previousInstallForgotten = forgetPreviousInstall();
  }

  return previousInstallForgotten;
}

function isNativePlatform(): boolean {
  return Platform.OS === "ios" || Platform.OS === "android";
}

/**
 * Reads a secret value from platform hardware-backed secure storage
 * (iOS Keychain / Android Keystore). If a legacy plaintext value still exists
 * in AsyncStorage from an earlier app version, migrates it once into
 * SecureStore and deletes the plaintext AsyncStorage copy.
 */
export async function getSecureItem(
  key: SecureItemKey,
): Promise<string | null> {
  if (!isNativePlatform()) {
    return AsyncStorage.getItem(key);
  }

  await forgetPreviousInstallSecrets();

  const secureValue: string | null = await SecureStore.getItemAsync(
    key,
    SECURE_STORE_OPTIONS,
  );
  if (secureValue !== null) {
    return secureValue;
  }

  const legacyValue: string | null = await AsyncStorage.getItem(key);
  if (legacyValue === null) {
    return null;
  }

  try {
    await SecureStore.setItemAsync(key, legacyValue, SECURE_STORE_OPTIONS);
    await AsyncStorage.removeItem(key);
  } catch {
    // Return the legacy value for this session; migration will retry on next read.
  }

  return legacyValue;
}

/**
 * Persists a secret value in hardware-backed secure storage and removes any
 * legacy plaintext copy from AsyncStorage.
 */
export async function setSecureItem(
  key: SecureItemKey,
  value: string,
): Promise<void> {
  if (!isNativePlatform()) {
    await AsyncStorage.setItem(key, value);
    return;
  }

  await forgetPreviousInstallSecrets();
  await SecureStore.setItemAsync(key, value, SECURE_STORE_OPTIONS);

  try {
    await AsyncStorage.removeItem(key);
  } catch {
    // Best-effort cleanup of any legacy plaintext slot.
  }
}

/**
 * Deletes a secret value from both hardware-backed secure storage and any
 * legacy AsyncStorage slot.
 */
export async function deleteSecureItem(key: SecureItemKey): Promise<void> {
  if (!isNativePlatform()) {
    await AsyncStorage.removeItem(key);
    return;
  }

  try {
    await SecureStore.deleteItemAsync(key, SECURE_STORE_OPTIONS);
  } finally {
    try {
      await AsyncStorage.removeItem(key);
    } catch {
      // Best-effort cleanup of any legacy plaintext slot.
    }
  }
}
