import AsyncStorage from "@react-native-async-storage/async-storage";
import Constants from "expo-constants";
import * as Notifications from "expo-notifications";
import { NativeEventEmitter, NativeModules, Platform } from "react-native";
import { NotificationChannelId } from "./channels";
import { NOTIFICATION_CATEGORIES } from "./categories";
import logger from "../utils/logger";

export type PushTransportPreference = "auto" | "expo" | "unifiedpush";

export const PUSH_TRANSPORT_PREFERENCE_KEY: string =
  "oneuptime_push_transport_preference";
export const UNIFIED_PUSH_DISTRIBUTOR_KEY: string =
  "oneuptime_unifiedpush_distributor";
export const UNIFIED_PUSH_KEYS_STORAGE_KEY: string =
  "oneuptime_unifiedpush_crypto_keys";
export const UNIFIED_PUSH_INSTANCE_ID: string = "oneuptime-oncall";

export const KNOWN_UNIFIED_PUSH_DISTRIBUTORS: ReadonlyArray<{
  packageName: string;
  label: string;
}> = [
  { packageName: "io.heckel.ntfy", label: "ntfy" },
  { packageName: "org.unifiedpush.distributor.nextpush", label: "NextPush" },
  {
    packageName: "org.unifiedpush.distributor.noprovider2push",
    label: "NoProvider2Push",
  },
];

export interface UnifiedPushStoredKeys {
  /** Base64url-encoded 65-byte uncompressed P-256 public key (0x04 || X || Y). */
  p256dh: string;
  /** PKCS#8 JWK representation of the P-256 private key for WebCrypto ECDH. */
  privateKeyJwk: JsonWebKey;
  /** Base64url-encoded 16-byte RFC 8291 authentication secret. */
  auth: string;
}

export interface UnifiedPushSubscriptionPayload {
  endpoint: string;
  keys: {
    p256dh: string;
    auth: string;
  };
  distributor?: string | undefined;
}

export interface UnifiedPushEnvelope {
  version?: number | undefined;
  title: string;
  body: string;
  data?: Record<string, string> | undefined;
  channelId?: string | undefined;
  categoryId?: string | undefined;
  isCriticalAlert?: boolean | undefined;
  url?: string | undefined;
}

export interface UnifiedPushNativeBridge {
  getDistributors: () => Promise<Array<string>>;
  registerDistributor: (
    distributorPackage: string,
    instanceId: string,
  ) => Promise<string | null>;
  unregister?: (instanceId: string) => Promise<void>;
  addMessageListener?: (listener: (payload: Uint8Array | string) => void) => {
    remove: () => void;
  };
}

let customBridgeOverride: UnifiedPushNativeBridge | null = null;

export function setUnifiedPushBridgeForTesting(
  bridge: UnifiedPushNativeBridge | null,
): void {
  customBridgeOverride = bridge;
}

export function getUnifiedPushBridge(): UnifiedPushNativeBridge | null {
  if (customBridgeOverride) {
    return customBridgeOverride;
  }

  if (Platform.OS !== "android") {
    return null;
  }

  const nativeModule:
    | {
        getDistributors?: () => Promise<Array<string>>;
        registerDistributor?: (
          distributorPackage: string,
          instanceId: string,
        ) => Promise<string | null>;
        unregister?: (instanceId: string) => Promise<void>;
      }
    | undefined = NativeModules["OneUptimeUnifiedPush"];

  if (
    !nativeModule ||
    typeof nativeModule.getDistributors !== "function" ||
    typeof nativeModule.registerDistributor !== "function"
  ) {
    return null;
  }

  const getDistributorsFn: () => Promise<Array<string>> =
    nativeModule.getDistributors.bind(nativeModule);
  const registerDistributorFn: (
    distributorPackage: string,
    instanceId: string,
  ) => Promise<string | null> =
    nativeModule.registerDistributor.bind(nativeModule);
  const unregisterFn: ((instanceId: string) => Promise<void>) | undefined =
    nativeModule.unregister
      ? nativeModule.unregister.bind(nativeModule)
      : undefined;

  return {
    getDistributors: getDistributorsFn,
    registerDistributor: registerDistributorFn,
    ...(unregisterFn ? { unregister: unregisterFn } : {}),
    addMessageListener: (
      listener: (payload: Uint8Array | string) => void,
    ): { remove: () => void } => {
      const emitter: NativeEventEmitter = new NativeEventEmitter(
        nativeModule as never,
      );
      const sub: { remove: () => void } = emitter.addListener(
        "UnifiedPushMessage",
        (event: { message?: string } | string): void => {
          if (typeof event === "string") {
            listener(event);
          } else if (typeof event?.message === "string") {
            listener(event.message);
          }
        },
      );
      return sub;
    },
  };
}

export function isUnifiedPushPreferredByBuild(): boolean {
  const extra: Record<string, unknown> | undefined = Constants.expoConfig
    ?.extra as Record<string, unknown> | undefined;
  return extra?.["unifiedPushPreferred"] === true;
}

export async function getPushTransportPreference(): Promise<PushTransportPreference> {
  try {
    const raw: string | null = await AsyncStorage.getItem(
      PUSH_TRANSPORT_PREFERENCE_KEY,
    );
    if (raw === "unifiedpush" || raw === "expo" || raw === "auto") {
      return raw;
    }
  } catch {
    // Unreadable storage falls back to default policy.
  }

  return isUnifiedPushPreferredByBuild() ? "unifiedpush" : "auto";
}

export async function setPushTransportPreference(
  preference: PushTransportPreference,
): Promise<void> {
  await AsyncStorage.setItem(PUSH_TRANSPORT_PREFERENCE_KEY, preference);
}

export async function getSavedUnifiedPushDistributor(): Promise<string | null> {
  try {
    return await AsyncStorage.getItem(UNIFIED_PUSH_DISTRIBUTOR_KEY);
  } catch {
    return null;
  }
}

export async function setSavedUnifiedPushDistributor(
  distributorPackage: string,
): Promise<void> {
  await AsyncStorage.setItem(UNIFIED_PUSH_DISTRIBUTOR_KEY, distributorPackage);
}

export async function discoverUnifiedPushDistributors(): Promise<
  Array<string>
> {
  const bridge: UnifiedPushNativeBridge | null = getUnifiedPushBridge();
  if (!bridge) {
    return [];
  }

  try {
    const list: Array<string> = await bridge.getDistributors();
    return Array.isArray(list)
      ? list.filter((item: unknown): item is string => {
          return typeof item === "string" && item.trim().length > 0;
        })
      : [];
  } catch (error: unknown) {
    logger.warn(
      "[UnifiedPush] Could not query installed UnifiedPush distributors:",
      error,
    );
    return [];
  }
}

export function selectPreferredDistributor(
  available: ReadonlyArray<string>,
  savedDistributor: string | null,
): string | null {
  if (available.length === 0) {
    return null;
  }

  if (savedDistributor && available.includes(savedDistributor)) {
    return savedDistributor;
  }

  for (const known of KNOWN_UNIFIED_PUSH_DISTRIBUTORS) {
    if (available.includes(known.packageName)) {
      return known.packageName;
    }
  }

  return available[0] ?? null;
}

// ---- Base64url & RFC 8291 (aes128gcm) pure WebCrypto helpers ----

const BASE64_ALPHABET: string =
  "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

export function bytesToBase64Url(bytes: Uint8Array): string {
  let base64: string = "";
  for (let i: number = 0; i < bytes.length; i += 3) {
    const b0: number = bytes[i]!;
    const hasB1: boolean = i + 1 < bytes.length;
    const hasB2: boolean = i + 2 < bytes.length;
    const b1: number = hasB1 ? bytes[i + 1]! : 0;
    const b2: number = hasB2 ? bytes[i + 2]! : 0;

    base64 += BASE64_ALPHABET[b0 >> 2];
    base64 += BASE64_ALPHABET[((b0 & 0x03) << 4) | (b1 >> 4)];
    base64 += hasB1 ? BASE64_ALPHABET[((b1 & 0x0f) << 2) | (b2 >> 6)] : "";
    base64 += hasB2 ? BASE64_ALPHABET[b2 & 0x3f] : "";
  }

  return base64.replace(/\+/g, "-").replace(/\//g, "_");
}

export function base64UrlToBytes(input: string): Uint8Array {
  const normalized: string = input
    .trim()
    .replace(/-/g, "+")
    .replace(/_/g, "/")
    .replace(/[=]+$/, "");

  const outLength: number = Math.floor((normalized.length * 3) / 4);
  const out: Uint8Array = new Uint8Array(outLength);
  let outIdx: number = 0;

  for (let i: number = 0; i < normalized.length; i += 4) {
    const c0: number = BASE64_ALPHABET.indexOf(normalized[i]!);
    const c1: number = BASE64_ALPHABET.indexOf(normalized[i + 1]!);
    const c2: number =
      i + 2 < normalized.length
        ? BASE64_ALPHABET.indexOf(normalized[i + 2]!)
        : -1;
    const c3: number =
      i + 3 < normalized.length
        ? BASE64_ALPHABET.indexOf(normalized[i + 3]!)
        : -1;

    if (c0 < 0 || c1 < 0) {
      throw new Error("Invalid base64url data.");
    }

    out[outIdx++] = (c0 << 2) | (c1 >> 4);
    if (c2 >= 0 && outIdx < outLength) {
      out[outIdx++] = ((c1 & 0x0f) << 4) | (c2 >> 2);
    }
    if (c3 >= 0 && outIdx < outLength) {
      out[outIdx++] = ((c2 & 0x03) << 6) | c3;
    }
  }

  return out;
}

function getWebCrypto(): Crypto {
  const cryptoObj: Crypto | undefined = globalThis.crypto;
  if (!cryptoObj?.subtle) {
    throw new Error(
      "WebCrypto subtle API is unavailable for UnifiedPush RFC 8291 encryption.",
    );
  }
  return cryptoObj;
}

function concatBytes(parts: ReadonlyArray<Uint8Array>): Uint8Array {
  const total: number = parts.reduce(
    (sum: number, part: Uint8Array): number => {
      return sum + part.length;
    },
    0,
  );
  const combined: Uint8Array = new Uint8Array(total);
  let offset: number = 0;
  for (const part of parts) {
    combined.set(part, offset);
    offset += part.length;
  }
  return combined;
}

function toArrayBuffer(bytes: Uint8Array): ArrayBuffer {
  const buffer: ArrayBuffer = new ArrayBuffer(bytes.byteLength);
  new Uint8Array(buffer).set(bytes);
  return buffer;
}

async function hmacSha256(
  keyBytes: Uint8Array,
  data: Uint8Array,
): Promise<Uint8Array> {
  const subtle: SubtleCrypto = getWebCrypto().subtle;
  const key: CryptoKey = await subtle.importKey(
    "raw",
    toArrayBuffer(keyBytes),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const sig: ArrayBuffer = await subtle.sign("HMAC", key, toArrayBuffer(data));
  return new Uint8Array(sig);
}

async function hkdfExpand(
  prk: Uint8Array,
  info: Uint8Array,
  length: number,
): Promise<Uint8Array> {
  const input: Uint8Array = concatBytes([info, new Uint8Array([0x01])]);
  const block: Uint8Array = await hmacSha256(prk, input);
  return block.subarray(0, length);
}

function encodeAscii(text: string): Uint8Array {
  const out: Uint8Array = new Uint8Array(text.length);
  for (let i: number = 0; i < text.length; i++) {
    out[i] = text.charCodeAt(i) & 0xff;
  }
  return out;
}

const WEBPUSH_INFO_PREFIX: Uint8Array = encodeAscii("WebPush: info\0");
const CEK_INFO: Uint8Array = encodeAscii("Content-Encoding: aes128gcm\0");
const NONCE_INFO: Uint8Array = encodeAscii("Content-Encoding: nonce\0");
const AES_128_GCM_HEADER_LENGTH: number = 16 + 4 + 1 + 65;

export async function generateUnifiedPushKeys(): Promise<UnifiedPushStoredKeys> {
  const cryptoObj: Crypto = getWebCrypto();
  const keyPair: CryptoKeyPair = (await cryptoObj.subtle.generateKey(
    { name: "ECDH", namedCurve: "P-256" },
    true,
    ["deriveBits"],
  )) as CryptoKeyPair;

  const rawPublic: ArrayBuffer = await cryptoObj.subtle.exportKey(
    "raw",
    keyPair.publicKey,
  );
  const privateKeyJwk: JsonWebKey = await cryptoObj.subtle.exportKey(
    "jwk",
    keyPair.privateKey,
  );

  const authBytes: Uint8Array<ArrayBuffer> = new Uint8Array(
    new ArrayBuffer(16),
  );
  cryptoObj.getRandomValues(authBytes);

  return {
    p256dh: bytesToBase64Url(new Uint8Array(rawPublic)),
    privateKeyJwk: privateKeyJwk,
    auth: bytesToBase64Url(authBytes),
  };
}

export async function getOrCreateUnifiedPushKeys(): Promise<UnifiedPushStoredKeys> {
  try {
    const raw: string | null = await AsyncStorage.getItem(
      UNIFIED_PUSH_KEYS_STORAGE_KEY,
    );
    if (raw) {
      const parsed: UnifiedPushStoredKeys = JSON.parse(
        raw,
      ) as UnifiedPushStoredKeys;
      if (parsed.p256dh && parsed.privateKeyJwk && parsed.auth) {
        return parsed;
      }
    }
  } catch {
    // Regenerate fresh keys if storage was corrupt or absent.
  }

  const created: UnifiedPushStoredKeys = await generateUnifiedPushKeys();
  await AsyncStorage.setItem(
    UNIFIED_PUSH_KEYS_STORAGE_KEY,
    JSON.stringify(created),
  );
  return created;
}

/**
 * Decrypts an RFC 8291 (`aes128gcm`) encrypted UnifiedPush payload delivered
 * by an internal or self-hosted distributor (e.g. ntfy or NextPush).
 */
export async function decryptUnifiedPushPayload(data: {
  ciphertext: Uint8Array;
  keys: UnifiedPushStoredKeys;
}): Promise<string> {
  const bytes: Uint8Array = data.ciphertext;
  if (bytes.length <= AES_128_GCM_HEADER_LENGTH + 16) {
    throw new Error("UnifiedPush RFC 8291 payload is truncated.");
  }

  const salt: Uint8Array = bytes.subarray(0, 16);
  const idLen: number = bytes[20]!;
  if (idLen !== 65) {
    throw new Error("UnifiedPush RFC 8291 header key length must be 65 bytes.");
  }

  const asPublicBytes: Uint8Array = bytes.subarray(
    21,
    AES_128_GCM_HEADER_LENGTH,
  );
  const encryptedBody: Uint8Array = bytes.subarray(AES_128_GCM_HEADER_LENGTH);
  const uaPublicBytes: Uint8Array = base64UrlToBytes(data.keys.p256dh);
  const authSecretBytes: Uint8Array = base64UrlToBytes(data.keys.auth);

  const subtle: SubtleCrypto = getWebCrypto().subtle;
  const uaPrivateKey: CryptoKey = await subtle.importKey(
    "jwk",
    data.keys.privateKeyJwk,
    { name: "ECDH", namedCurve: "P-256" },
    false,
    ["deriveBits"],
  );
  const asPublicKey: CryptoKey = await subtle.importKey(
    "raw",
    toArrayBuffer(asPublicBytes),
    { name: "ECDH", namedCurve: "P-256" },
    false,
    [],
  );

  const ecdhBits: ArrayBuffer = await subtle.deriveBits(
    { name: "ECDH", public: asPublicKey },
    uaPrivateKey,
    256,
  );
  const ecdhSecret: Uint8Array = new Uint8Array(ecdhBits);

  const prkKey: Uint8Array = await hmacSha256(authSecretBytes, ecdhSecret);
  const keyInfo: Uint8Array = concatBytes([
    WEBPUSH_INFO_PREFIX,
    uaPublicBytes,
    asPublicBytes,
  ]);
  const ikm: Uint8Array = await hkdfExpand(prkKey, keyInfo, 32);

  const prk: Uint8Array = await hmacSha256(salt, ikm);
  const cekBytes: Uint8Array = await hkdfExpand(prk, CEK_INFO, 16);
  const nonceBytes: Uint8Array = await hkdfExpand(prk, NONCE_INFO, 12);

  const aesKey: CryptoKey = await subtle.importKey(
    "raw",
    toArrayBuffer(cekBytes),
    { name: "AES-GCM" },
    false,
    ["decrypt"],
  );

  const decryptedBuffer: ArrayBuffer = await subtle.decrypt(
    { name: "AES-GCM", iv: toArrayBuffer(nonceBytes) },
    aesKey,
    toArrayBuffer(encryptedBody),
  );
  const padded: Uint8Array = new Uint8Array(decryptedBuffer);

  let end: number = padded.length - 1;
  while (end >= 0 && padded[end] === 0x00) {
    end--;
  }
  if (end < 0 || padded[end] !== 0x02) {
    throw new Error(
      "UnifiedPush decrypted payload is missing RFC 8188 delimiter.",
    );
  }

  return new TextDecoder().decode(padded.subarray(0, end));
}

export function serializeUnifiedPushToken(
  subscription: UnifiedPushSubscriptionPayload,
): string {
  return JSON.stringify(subscription);
}

export async function obtainUnifiedPushToken(): Promise<string | null> {
  const bridge: UnifiedPushNativeBridge | null = getUnifiedPushBridge();
  if (!bridge) {
    return null;
  }

  const distributors: Array<string> = await discoverUnifiedPushDistributors();
  const savedDistributor: string | null =
    await getSavedUnifiedPushDistributor();
  const chosenDistributor: string | null = selectPreferredDistributor(
    distributors,
    savedDistributor,
  );

  if (!chosenDistributor) {
    return null;
  }

  try {
    const endpoint: string | null = await bridge.registerDistributor(
      chosenDistributor,
      UNIFIED_PUSH_INSTANCE_ID,
    );
    if (!endpoint || !endpoint.trim()) {
      return null;
    }

    await setSavedUnifiedPushDistributor(chosenDistributor);
    const keys: UnifiedPushStoredKeys = await getOrCreateUnifiedPushKeys();

    return serializeUnifiedPushToken({
      endpoint: endpoint.trim(),
      keys: {
        p256dh: keys.p256dh,
        auth: keys.auth,
      },
      distributor: chosenDistributor,
    });
  } catch (error: unknown) {
    logger.warn("[UnifiedPush] Failed to obtain UnifiedPush endpoint:", error);
    return null;
  }
}

export function parseUnifiedPushEnvelope(rawJson: string): UnifiedPushEnvelope {
  const parsed: unknown = JSON.parse(rawJson);
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error("UnifiedPush payload is not a JSON object.");
  }

  const obj: Record<string, unknown> = parsed as Record<string, unknown>;
  const title: string =
    typeof obj["title"] === "string" && obj["title"].trim()
      ? obj["title"]
      : "OneUptime On-Call Notification";
  const body: string = typeof obj["body"] === "string" ? obj["body"] : "";
  const rawData: unknown = obj["data"];
  const data: Record<string, string> = {};

  if (rawData && typeof rawData === "object" && !Array.isArray(rawData)) {
    for (const [k, v] of Object.entries(rawData as Record<string, unknown>)) {
      if (v !== undefined && v !== null) {
        data[k] = String(v);
      }
    }
  }

  return {
    ...(typeof obj["version"] === "number" ? { version: obj["version"] } : {}),
    title: title,
    body: body,
    data: data,
    ...(typeof obj["channelId"] === "string"
      ? { channelId: obj["channelId"] }
      : {}),
    ...(typeof obj["categoryId"] === "string"
      ? { categoryId: obj["categoryId"] }
      : {}),
    isCriticalAlert: Boolean(obj["isCriticalAlert"]),
    ...(typeof obj["url"] === "string" ? { url: obj["url"] } : {}),
  };
}

/**
 * Presents a decrypted UnifiedPush payload as a local critical/high-priority
 * notification using the exact same Android notification channels and
 * interactive Acknowledge/Escalate categories used by Expo Push notifications.
 */
export async function presentUnifiedPushNotification(
  envelope: UnifiedPushEnvelope,
): Promise<string> {
  const channelId: string =
    envelope.channelId ||
    (envelope.isCriticalAlert
      ? NotificationChannelId.CRITICAL
      : NotificationChannelId.HIGH);

  const isKnownCategoryId: boolean = Boolean(
    envelope.categoryId &&
      NOTIFICATION_CATEGORIES.some((item: { identifier: string }): boolean => {
        return item.identifier === envelope.categoryId;
      }),
  );
  const categoryIdentifier: string | undefined = isKnownCategoryId
    ? envelope.categoryId
    : undefined;

  return await Notifications.scheduleNotificationAsync({
    content: {
      title: envelope.title,
      body: envelope.body,
      data: envelope.data || {},
      sound: "default",
      priority:
        Notifications.AndroidNotificationPriority?.MAX ??
        ("max" as Notifications.AndroidNotificationPriority),
      ...(categoryIdentifier ? { categoryIdentifier } : {}),
    },
    trigger:
      Platform.OS === "android"
        ? ({
            channelId: channelId,
          } as Notifications.NotificationTriggerInput)
        : null,
  });
}

/**
 * Handles a raw encrypted UnifiedPush message (Uint8Array or base64url/base64 string),
 * decrypts it with the stored P-256 keypair, presents the local notification,
 * and invokes optional refresh callback.
 */
export async function handleIncomingUnifiedPushMessage(
  rawPayload: Uint8Array | string,
  options: {
    onDecrypted?: (envelope: UnifiedPushEnvelope) => void;
  } = {},
): Promise<UnifiedPushEnvelope | null> {
  try {
    const keys: UnifiedPushStoredKeys = await getOrCreateUnifiedPushKeys();
    const ciphertext: Uint8Array =
      typeof rawPayload === "string"
        ? base64UrlToBytes(rawPayload)
        : rawPayload;

    const decryptedJson: string = await decryptUnifiedPushPayload({
      ciphertext: ciphertext,
      keys: keys,
    });
    const envelope: UnifiedPushEnvelope =
      parseUnifiedPushEnvelope(decryptedJson);

    options.onDecrypted?.(envelope);
    await presentUnifiedPushNotification(envelope);
    return envelope;
  } catch (error: unknown) {
    logger.warn(
      "[UnifiedPush] Failed to decrypt or display incoming UnifiedPush payload:",
      error,
    );
    return null;
  }
}

export function subscribeUnifiedPushMessages(
  onDecrypted?: (envelope: UnifiedPushEnvelope) => void,
): { remove: () => void } | null {
  const bridge: UnifiedPushNativeBridge | null = getUnifiedPushBridge();
  if (!bridge?.addMessageListener) {
    return null;
  }

  return bridge.addMessageListener((payload: Uint8Array | string): void => {
    void handleIncomingUnifiedPushMessage(payload, {
      ...(onDecrypted ? { onDecrypted } : {}),
    });
  });
}
