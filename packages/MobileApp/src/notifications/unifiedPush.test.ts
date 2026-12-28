import AsyncStorage from "@react-native-async-storage/async-storage";
import * as Notifications from "expo-notifications";
import { Platform } from "react-native";
import crypto from "node:crypto";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  bytesToBase64Url,
  decryptUnifiedPushPayload,
  discoverUnifiedPushDistributors,
  generateUnifiedPushKeys,
  handleIncomingUnifiedPushMessage,
  obtainUnifiedPushToken,
  selectPreferredDistributor,
  setUnifiedPushBridgeForTesting,
  type UnifiedPushEnvelope,
  type UnifiedPushStoredKeys,
} from "./unifiedPush";
import { NotificationChannelId } from "./channels";
import { ON_CALL_PAGE_CATEGORY } from "./categories";

/**
 * Reference Node RFC 8291 (`aes128gcm`) encryptor mirroring backend
 * `UnifiedPushCrypto.encryptAes128Gcm`, proving byte-for-byte wire
 * compatibility between OneUptime Server and MobileApp WebCrypto decryption.
 */
function encryptLikeOneUptimeServer(data: {
  plaintext: string;
  p256dh: string;
  auth: string;
}): Uint8Array {
  const uaPublic: Buffer = Buffer.from(data.p256dh, "base64url");
  const authSecret: Buffer = Buffer.from(data.auth, "base64url");

  const asEcdh: crypto.ECDH = crypto.createECDH("prime256v1");
  asEcdh.generateKeys();
  const asPublic: Buffer = asEcdh.getPublicKey(undefined, "uncompressed");
  const ecdhSecret: Buffer = asEcdh.computeSecret(uaPublic);

  const prkKey: Buffer = crypto
    .createHmac("sha256", authSecret)
    .update(ecdhSecret)
    .digest();
  const keyInfo: Buffer = Buffer.concat([
    Buffer.from("WebPush: info\0", "ascii"),
    uaPublic,
    asPublic,
  ]);
  const ikm: Buffer = crypto
    .createHmac("sha256", prkKey)
    .update(Buffer.concat([keyInfo, Buffer.from([0x01])]))
    .digest();

  const salt: Buffer = crypto.randomBytes(16);
  const prk: Buffer = crypto.createHmac("sha256", salt).update(ikm).digest();
  const cek: Buffer = crypto
    .createHmac("sha256", prk)
    .update(
      Buffer.concat([
        Buffer.from("Content-Encoding: aes128gcm\0", "ascii"),
        Buffer.from([0x01]),
      ]),
    )
    .digest()
    .subarray(0, 16);
  const nonce: Buffer = crypto
    .createHmac("sha256", prk)
    .update(
      Buffer.concat([
        Buffer.from("Content-Encoding: nonce\0", "ascii"),
        Buffer.from([0x01]),
      ]),
    )
    .digest()
    .subarray(0, 12);

  const padded: Buffer = Buffer.concat([
    Buffer.from(data.plaintext, "utf8"),
    Buffer.from([0x02]),
  ]);
  const cipher: crypto.CipherGCM = crypto.createCipheriv(
    "aes-128-gcm",
    cek,
    nonce,
  );
  const encrypted: Buffer = Buffer.concat([
    cipher.update(padded),
    cipher.final(),
  ]);
  const tag: Buffer = cipher.getAuthTag();

  const header: Buffer = Buffer.alloc(86);
  salt.copy(header, 0);
  header.writeUInt32BE(4096, 16);
  header.writeUInt8(65, 20);
  asPublic.copy(header, 21);

  return new Uint8Array(Buffer.concat([header, encrypted, tag]));
}

describe("UnifiedPush mobile client (distributor discovery, RFC 8291 decrypt, local critical alerts)", () => {
  beforeEach(async () => {
    await AsyncStorage.clear();
    setUnifiedPushBridgeForTesting(null);
    jest
      .spyOn(Notifications, "scheduleNotificationAsync")
      .mockResolvedValue("local-notif-id" as never);
  });

  afterEach(() => {
    setUnifiedPushBridgeForTesting(null);
    jest.restoreAllMocks();
  });

  test("selects saved distributor first, otherwise prefers ntfy and NextPush", () => {
    expect(
      selectPreferredDistributor(
        ["com.example.custom", "io.heckel.ntfy"],
        null,
      ),
    ).toBe("io.heckel.ntfy");

    expect(
      selectPreferredDistributor(
        ["com.example.custom", "io.heckel.ntfy"],
        "com.example.custom",
      ),
    ).toBe("com.example.custom");

    expect(
      selectPreferredDistributor(
        ["org.unifiedpush.distributor.nextpush"],
        "missing.pkg",
      ),
    ).toBe("org.unifiedpush.distributor.nextpush");

    expect(selectPreferredDistributor([], null)).toBeNull();
  });

  test("discovers distributors and registers an endpoint with RFC 8291 keys", async () => {
    const registerDistributor: jest.Mock = jest.fn(async () => {
      return "https://ntfy.corp.internal/up-device-99";
    });
    setUnifiedPushBridgeForTesting({
      getDistributors: async () => {
        return ["io.heckel.ntfy"];
      },
      registerDistributor: registerDistributor as never,
    });

    const found: Array<string> = await discoverUnifiedPushDistributors();
    expect(found).toEqual(["io.heckel.ntfy"]);

    const serialized: string | null = await obtainUnifiedPushToken();
    expect(serialized).not.toBeNull();

    const parsed: {
      endpoint: string;
      distributor: string;
      keys: { p256dh: string; auth: string };
    } = JSON.parse(serialized!);
    expect(parsed.endpoint).toBe("https://ntfy.corp.internal/up-device-99");
    expect(parsed.distributor).toBe("io.heckel.ntfy");
    expect(Buffer.from(parsed.keys.p256dh, "base64url").length).toBe(65);
    expect(Buffer.from(parsed.keys.auth, "base64url").length).toBe(16);
  });

  test("decrypts server-encrypted RFC 8291 payload and schedules local critical alert with Acknowledge/Escalate category", async () => {
    const keys: UnifiedPushStoredKeys = await generateUnifiedPushKeys();
    await AsyncStorage.setItem(
      "oneuptime_unifiedpush_crypto_keys",
      JSON.stringify(keys),
    );

    const serverEnvelope: UnifiedPushEnvelope = {
      version: 1,
      title: "Critical Incident INC-88",
      body: "Air-gapped database failover triggered.",
      channelId: NotificationChannelId.CRITICAL_KLAXON,
      categoryId: ON_CALL_PAGE_CATEGORY,
      isCriticalAlert: true,
      data: {
        entityType: "incident",
        entityId: "inc-88",
        projectId: "proj-1",
      },
    };

    const encrypted: Uint8Array = encryptLikeOneUptimeServer({
      plaintext: JSON.stringify(serverEnvelope),
      p256dh: keys.p256dh,
      auth: keys.auth,
    });

    const plain: string = await decryptUnifiedPushPayload({
      ciphertext: encrypted,
      keys: keys,
    });
    expect(JSON.parse(plain)).toEqual(serverEnvelope);

    const onDecrypted: jest.Mock = jest.fn();
    const handled: UnifiedPushEnvelope | null =
      await handleIncomingUnifiedPushMessage(bytesToBase64Url(encrypted), {
        onDecrypted: onDecrypted as never,
      });

    expect(handled?.title).toBe("Critical Incident INC-88");
    expect(onDecrypted).toHaveBeenCalledWith(
      expect.objectContaining({ title: "Critical Incident INC-88" }),
    );

    expect(Notifications.scheduleNotificationAsync).toHaveBeenCalledWith(
      expect.objectContaining({
        content: expect.objectContaining({
          title: "Critical Incident INC-88",
          body: "Air-gapped database failover triggered.",
          categoryIdentifier: ON_CALL_PAGE_CATEGORY,
          data: {
            entityType: "incident",
            entityId: "inc-88",
            projectId: "proj-1",
          },
        }),
        trigger:
          Platform.OS === "android"
            ? { channelId: NotificationChannelId.CRITICAL_KLAXON }
            : null,
      }),
    );
  });

  test("returns null safely when an incoming UnifiedPush payload is corrupted", async () => {
    const keys: UnifiedPushStoredKeys = await generateUnifiedPushKeys();
    await AsyncStorage.setItem(
      "oneuptime_unifiedpush_crypto_keys",
      JSON.stringify(keys),
    );

    const result: UnifiedPushEnvelope | null =
      await handleIncomingUnifiedPushMessage(new Uint8Array([1, 2, 3, 4]));

    expect(result).toBeNull();
    expect(Notifications.scheduleNotificationAsync).not.toHaveBeenCalled();
  });
});
