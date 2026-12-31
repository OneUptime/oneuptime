import AsyncStorage from "@react-native-async-storage/async-storage";
import * as SecureStore from "expo-secure-store";
import { Platform } from "react-native";

const SECURE_STORE_OPTIONS: SecureStore.SecureStoreOptions = {
  keychainAccessible: SecureStore.AFTER_FIRST_UNLOCK_THIS_DEVICE_ONLY,
};

function isNativePlatform(): boolean {
  return Platform.OS === "ios" || Platform.OS === "android";
}

/**
 * Reads a secret value from platform hardware-backed secure storage
 * (iOS Keychain / Android Keystore). If a legacy plaintext value still exists
 * in AsyncStorage from an earlier app version, migrates it once into
 * SecureStore and deletes the plaintext AsyncStorage copy.
 */
export async function getSecureItem(key: string): Promise<string | null> {
  if (!isNativePlatform()) {
    return AsyncStorage.getItem(key);
  }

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
export async function setSecureItem(key: string, value: string): Promise<void> {
  if (!isNativePlatform()) {
    await AsyncStorage.setItem(key, value);
    return;
  }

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
export async function deleteSecureItem(key: string): Promise<void> {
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
