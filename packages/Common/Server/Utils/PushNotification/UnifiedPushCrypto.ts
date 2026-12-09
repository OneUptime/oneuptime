import crypto from "crypto";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";

export interface UnifiedPushKeys {
  p256dh: string;
  auth: string;
}

export interface UnifiedPushSubscription {
  endpoint: string;
  keys: UnifiedPushKeys;
  distributor?: string | undefined;
}

export interface UnifiedPushKeyPair {
  publicKey: Buffer;
  privateKey: Buffer;
  authSecret: Buffer;
  p256dh: string;
  auth: string;
}

const WEBPUSH_INFO_PREFIX: Buffer = Buffer.from("WebPush: info\0", "ascii");
const CEK_INFO: Buffer = Buffer.from("Content-Encoding: aes128gcm\0", "ascii");
const NONCE_INFO: Buffer = Buffer.from("Content-Encoding: nonce\0", "ascii");
const AES_128_GCM_RECORD_SIZE: number = 4096;
const SALT_LENGTH: number = 16;
const AUTH_SECRET_LENGTH: number = 16;
const UNCOMPRESSED_P256_PUBLIC_KEY_LENGTH: number = 65;
const AES_128_KEY_LENGTH: number = 16;
const AES_GCM_NONCE_LENGTH: number = 12;
const AES_GCM_TAG_LENGTH: number = 16;
const AES_128_GCM_HEADER_LENGTH: number =
  SALT_LENGTH + 4 + 1 + UNCOMPRESSED_P256_PUBLIC_KEY_LENGTH;
const BASE64URL_PATTERN: RegExp = /^[A-Za-z0-9_-]+={0,2}$/;

function decodeBase64Url(value: string, label: string): Buffer {
  const trimmed: string = value.trim();

  if (!trimmed || !BASE64URL_PATTERN.test(trimmed)) {
    throw new BadDataException(
      `UnifiedPush ${label} must be base64url encoded.`,
    );
  }

  return Buffer.from(trimmed, "base64url");
}

function hkdfExtract(salt: Buffer, ikm: Buffer): Buffer {
  return crypto.createHmac("sha256", salt).update(ikm).digest();
}

function hkdfExpand(prk: Buffer, info: Buffer, length: number): Buffer {
  // RFC 5869 single-block HKDF-Expand (all RFC 8291 lengths are <= 32 bytes).
  if (length <= 0 || length > 32) {
    throw new BadDataException(
      "HKDF output length must be between 1 and 32 bytes.",
    );
  }

  return crypto
    .createHmac("sha256", prk)
    .update(Buffer.concat([info, Buffer.from([0x01])]))
    .digest()
    .subarray(0, length);
}

/**
 * Pure-Node RFC 8291 + RFC 8188 (`aes128gcm`) WebPush payload encryption and
 * decryption for UnifiedPush endpoints, plus strict subscription validation.
 */
export default class UnifiedPushCrypto {
  public static generateKeyPair(): UnifiedPushKeyPair {
    const ecdh: crypto.ECDH = crypto.createECDH("prime256v1");
    ecdh.generateKeys();

    const publicKey: Buffer = ecdh.getPublicKey(undefined, "uncompressed");
    const privateKey: Buffer = ecdh.getPrivateKey();
    const authSecret: Buffer = crypto.randomBytes(AUTH_SECRET_LENGTH);

    return {
      publicKey: publicKey,
      privateKey: privateKey,
      authSecret: authSecret,
      p256dh: publicKey.toString("base64url"),
      auth: authSecret.toString("base64url"),
    };
  }

  public static parseSubscription(
    deviceToken: unknown,
  ): UnifiedPushSubscription {
    if (!deviceToken || typeof deviceToken !== "string") {
      throw new BadDataException("A UnifiedPush subscription is required.");
    }

    let raw: unknown;
    try {
      raw = JSON.parse(deviceToken);
    } catch {
      throw new BadDataException(
        "The UnifiedPush subscription must be valid JSON.",
      );
    }

    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      throw new BadDataException(
        "The UnifiedPush subscription must be a JSON object.",
      );
    }

    const obj: JSONObject = raw as JSONObject;
    const endpoint: unknown = obj["endpoint"];

    if (!endpoint || typeof endpoint !== "string" || !endpoint.trim()) {
      throw new BadDataException(
        "The UnifiedPush subscription is missing its endpoint URL.",
      );
    }

    let parsedUrl: globalThis.URL;
    try {
      parsedUrl = new globalThis.URL(endpoint.trim());
    } catch {
      throw new BadDataException(
        "The UnifiedPush subscription endpoint is not a valid URL.",
      );
    }

    if (parsedUrl.protocol !== "https:" && parsedUrl.protocol !== "http:") {
      throw new BadDataException(
        "The UnifiedPush subscription endpoint must use http or https.",
      );
    }

    if (parsedUrl.username || parsedUrl.password) {
      throw new BadDataException(
        "The UnifiedPush subscription endpoint must not include embedded credentials.",
      );
    }

    const keysRaw: unknown = obj["keys"];
    if (!keysRaw || typeof keysRaw !== "object" || Array.isArray(keysRaw)) {
      throw new BadDataException(
        "The UnifiedPush subscription must include RFC 8291 encryption keys (p256dh and auth).",
      );
    }

    const keysObj: JSONObject = keysRaw as JSONObject;
    const p256dh: unknown = keysObj["p256dh"];
    const auth: unknown = keysObj["auth"];

    if (typeof p256dh !== "string" || typeof auth !== "string") {
      throw new BadDataException(
        "The UnifiedPush subscription must include string p256dh and auth keys.",
      );
    }

    const uaPublic: Buffer = decodeBase64Url(p256dh, "p256dh key");
    if (
      uaPublic.length !== UNCOMPRESSED_P256_PUBLIC_KEY_LENGTH ||
      uaPublic[0] !== 0x04
    ) {
      throw new BadDataException(
        "The UnifiedPush p256dh key must be an uncompressed 65-byte P-256 public key.",
      );
    }

    // Verify the public key lies on the prime256v1 curve.
    try {
      const probe: crypto.ECDH = crypto.createECDH("prime256v1");
      probe.generateKeys();
      probe.computeSecret(uaPublic);
    } catch {
      throw new BadDataException(
        "The UnifiedPush p256dh key is not a valid P-256 curve point.",
      );
    }

    const authSecret: Buffer = decodeBase64Url(auth, "auth secret");
    if (authSecret.length !== AUTH_SECRET_LENGTH) {
      throw new BadDataException(
        "The UnifiedPush auth secret must be 16 bytes.",
      );
    }

    const distributor: unknown = obj["distributor"];

    return {
      endpoint: parsedUrl.toString(),
      keys: {
        p256dh: p256dh.trim(),
        auth: auth.trim(),
      },
      ...(typeof distributor === "string" && distributor.trim()
        ? { distributor: distributor.trim() }
        : {}),
    };
  }

  /**
   * Encrypts a notification payload using RFC 8291 (`aes128gcm`) so that
   * internal or third-party UnifiedPush distributors cannot read alert text.
   */
  public static encryptAes128Gcm(data: {
    plaintext: Buffer;
    p256dh: string;
    auth: string;
    salt?: Buffer | undefined;
    applicationServerPrivateKey?: Buffer | undefined;
  }): Buffer {
    const uaPublic: Buffer = decodeBase64Url(data.p256dh, "p256dh key");
    const authSecret: Buffer = decodeBase64Url(data.auth, "auth secret");

    if (
      uaPublic.length !== UNCOMPRESSED_P256_PUBLIC_KEY_LENGTH ||
      uaPublic[0] !== 0x04
    ) {
      throw new BadDataException(
        "The UnifiedPush p256dh key must be an uncompressed 65-byte P-256 public key.",
      );
    }

    if (authSecret.length !== AUTH_SECRET_LENGTH) {
      throw new BadDataException(
        "The UnifiedPush auth secret must be 16 bytes.",
      );
    }

    const asEcdh: crypto.ECDH = crypto.createECDH("prime256v1");
    if (data.applicationServerPrivateKey) {
      asEcdh.setPrivateKey(data.applicationServerPrivateKey);
    } else {
      asEcdh.generateKeys();
    }

    const asPublic: Buffer = asEcdh.getPublicKey(undefined, "uncompressed");
    const ecdhSecret: Buffer = asEcdh.computeSecret(uaPublic);

    const prkKey: Buffer = hkdfExtract(authSecret, ecdhSecret);
    const keyInfo: Buffer = Buffer.concat([
      WEBPUSH_INFO_PREFIX,
      uaPublic,
      asPublic,
    ]);
    const ikm: Buffer = hkdfExpand(prkKey, keyInfo, 32);

    const salt: Buffer = data.salt ?? crypto.randomBytes(SALT_LENGTH);
    if (salt.length !== SALT_LENGTH) {
      throw new BadDataException("RFC 8291 salt must be 16 bytes.");
    }

    const prk: Buffer = hkdfExtract(salt, ikm);
    const cek: Buffer = hkdfExpand(prk, CEK_INFO, AES_128_KEY_LENGTH);
    const nonce: Buffer = hkdfExpand(prk, NONCE_INFO, AES_GCM_NONCE_LENGTH);

    // Single final record: plaintext || 0x02 delimiter (RFC 8188 Section 2).
    const paddedPlaintext: Buffer = Buffer.concat([
      data.plaintext,
      Buffer.from([0x02]),
    ]);

    const recordSize: number = Math.max(
      AES_128_GCM_RECORD_SIZE,
      paddedPlaintext.length + AES_GCM_TAG_LENGTH,
    );

    const cipher: crypto.CipherGCM = crypto.createCipheriv(
      "aes-128-gcm",
      cek,
      nonce,
    );
    const encrypted: Buffer = Buffer.concat([
      cipher.update(paddedPlaintext),
      cipher.final(),
    ]);
    const authTag: Buffer = cipher.getAuthTag();

    const header: Buffer = Buffer.alloc(AES_128_GCM_HEADER_LENGTH);
    salt.copy(header, 0);
    header.writeUInt32BE(recordSize, SALT_LENGTH);
    header.writeUInt8(asPublic.length, SALT_LENGTH + 4);
    asPublic.copy(header, SALT_LENGTH + 5);

    return Buffer.concat([header, encrypted, authTag]);
  }

  /**
   * Decrypts an RFC 8291 (`aes128gcm`) encrypted payload using the device's
   * P-256 private key and 16-byte authentication secret.
   */
  public static decryptAes128Gcm(data: {
    ciphertext: Buffer;
    userAgentPrivateKey: Buffer;
    authSecret: Buffer;
  }): Buffer {
    if (
      data.ciphertext.length <=
      AES_128_GCM_HEADER_LENGTH + AES_GCM_TAG_LENGTH
    ) {
      throw new BadDataException("RFC 8291 payload is truncated.");
    }

    const salt: Buffer = data.ciphertext.subarray(0, SALT_LENGTH);
    const idLen: number = data.ciphertext.readUInt8(SALT_LENGTH + 4);

    if (idLen !== UNCOMPRESSED_P256_PUBLIC_KEY_LENGTH) {
      throw new BadDataException(
        "RFC 8291 key identifier must be a 65-byte uncompressed P-256 public key.",
      );
    }

    const asPublic: Buffer = data.ciphertext.subarray(
      SALT_LENGTH + 5,
      AES_128_GCM_HEADER_LENGTH,
    );
    const encryptedWithTag: Buffer = data.ciphertext.subarray(
      AES_128_GCM_HEADER_LENGTH,
    );
    const encrypted: Buffer = encryptedWithTag.subarray(
      0,
      encryptedWithTag.length - AES_GCM_TAG_LENGTH,
    );
    const authTag: Buffer = encryptedWithTag.subarray(
      encryptedWithTag.length - AES_GCM_TAG_LENGTH,
    );

    const uaEcdh: crypto.ECDH = crypto.createECDH("prime256v1");
    uaEcdh.setPrivateKey(data.userAgentPrivateKey);
    const uaPublic: Buffer = uaEcdh.getPublicKey(undefined, "uncompressed");
    const ecdhSecret: Buffer = uaEcdh.computeSecret(asPublic);

    const prkKey: Buffer = hkdfExtract(data.authSecret, ecdhSecret);
    const keyInfo: Buffer = Buffer.concat([
      WEBPUSH_INFO_PREFIX,
      uaPublic,
      asPublic,
    ]);
    const ikm: Buffer = hkdfExpand(prkKey, keyInfo, 32);

    const prk: Buffer = hkdfExtract(salt, ikm);
    const cek: Buffer = hkdfExpand(prk, CEK_INFO, AES_128_KEY_LENGTH);
    const nonce: Buffer = hkdfExpand(prk, NONCE_INFO, AES_GCM_NONCE_LENGTH);

    const decipher: crypto.DecipherGCM = crypto.createDecipheriv(
      "aes-128-gcm",
      cek,
      nonce,
    );
    decipher.setAuthTag(authTag);

    const padded: Buffer = Buffer.concat([
      decipher.update(encrypted),
      decipher.final(),
    ]);

    // Strip trailing 0x00 padding and final 0x02 record delimiter.
    let end: number = padded.length - 1;
    while (end >= 0 && padded[end] === 0x00) {
      end--;
    }

    if (end < 0 || padded[end] !== 0x02) {
      throw new BadDataException(
        "RFC 8291 decrypted record is missing its delimiter byte.",
      );
    }

    return padded.subarray(0, end);
  }
}
