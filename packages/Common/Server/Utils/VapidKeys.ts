import crypto from "crypto";
import { VapidPrivateKey, VapidPublicKey } from "../EnvironmentConfig";

/*
 * THE KEY PAIR THIS SERVER PUSHES TO BROWSERS WITH (VAPID, #12843)
 *
 * A browser subscribes to push notifications with the server's public key,
 * and its push service takes a push only when it is signed with the private
 * key of that pair. So the pair has to stay the same: a browser subscribed
 * with one pair gets nothing signed with another, until it is registered
 * again.
 *
 * VAPID_PUBLIC_KEY AND VAPID_PRIVATE_KEY, WHEN BOTH ARE SET
 *
 * That pair, always: npm start writes one into config.env the first time it
 * runs (Scripts/Install/ReplacePlaceholderSecrets.js), and an operator may
 * set a pair of their own anywhere.
 *
 * NEITHER SET: THE INSTALLATION'S OWN
 *
 * The quick start, the Helm chart and a `docker compose up` without npm start
 * set neither. Such an installation pushes with a pair of its own: made by
 * the first process to start and kept in Postgres, the private key encrypted
 * with ENCRYPTION_SECRET (InstanceVapidKey), so every app and worker process,
 * and every restart, pushes with the same pair
 * (InstanceVapidKeyService.loadVapidKeys, which App/Index.ts awaits right
 * after it connects to Postgres, before it serves a request or starts a
 * worker). The Dashboard is given its public key in env.js, where it reads
 * VAPID_PUBLIC_KEY (Server/Utils/FrontendEnvironment).
 *
 * ONE SET WITHOUT THE OTHER
 *
 * Neither is used, and no pair is made: a private key made here would not
 * be the one of the public key the operator set, nor the other way round.
 * Browser push stays off, the app says at start which key is missing, and
 * the server's setup checklist says browser push is not set up.
 */

export interface VapidKeyPair {
  // The uncompressed P-256 point, 65 bytes, as URL-safe base64 without padding.
  publicKey: string;
  // The P-256 private scalar, 32 bytes, as URL-safe base64 without padding.
  privateKey: string;
}

// What the environment holds: both keys, neither, or one of them.
export type VapidEnvironmentKeys =
  | { state: "both"; keyPair: VapidKeyPair }
  | { state: "neither" }
  | { state: "one"; missing: string; set: string };

export const VAPID_PUBLIC_KEY_SETTING: string = "VAPID_PUBLIC_KEY";
export const VAPID_PRIVATE_KEY_SETTING: string = "VAPID_PRIVATE_KEY";

// prime256v1, the curve VAPID signs with (RFC 8292).
const CURVE: string = "prime256v1";
const PUBLIC_KEY_BYTES: number = 65;
const PRIVATE_KEY_BYTES: number = 32;
// An uncompressed point starts with 0x04 (SEC 1).
const UNCOMPRESSED_POINT_PREFIX: number = 0x04;
// URL-safe base64 without padding, as web-push takes a key.
const BASE64URL_PATTERN: RegExp = /^[A-Za-z0-9_-]+$/;

const toBase64Url: (bytes: Buffer) => string = (bytes: Buffer): string => {
  return bytes
    .toString("base64")
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/[=]+$/, "");
};

const fromBase64Url: (text: string) => Buffer | null = (
  text: string,
): Buffer | null => {
  if (!BASE64URL_PATTERN.test(text)) {
    return null;
  }

  return Buffer.from(text.replace(/-/g, "+").replace(/_/g, "/"), "base64");
};

// `bytes`, with zeros in front up to `length`: OpenSSL leaves leading zeros out.
const padded: (bytes: Buffer, length: number) => Buffer = (
  bytes: Buffer,
  length: number,
): Buffer => {
  return bytes.length >= length
    ? bytes
    : Buffer.concat([Buffer.alloc(length - bytes.length), bytes]);
};

const trimmed: (value: string | undefined) => string = (
  value: string | undefined,
): string => {
  return (value || "").trim();
};

export default class VapidKeys {
  /*
   * The installation's own pair, once loaded from Postgres. Only ever used
   * while the environment sets neither key.
   */
  private static installationKeyPair: VapidKeyPair | null = null;

  /*
   * What VAPID_PUBLIC_KEY and VAPID_PRIVATE_KEY hold (VAPID_PRIVATE_KEY_FILE
   * has put its file's contents in VAPID_PRIVATE_KEY by now, SecretFiles).
   */
  public static readEnvironment(): VapidEnvironmentKeys {
    const publicKey: string = trimmed(VapidPublicKey);
    const privateKey: string = trimmed(VapidPrivateKey);

    if (publicKey && privateKey) {
      return { state: "both", keyPair: { publicKey, privateKey } };
    }

    if (!publicKey && !privateKey) {
      return { state: "neither" };
    }

    return publicKey
      ? {
          state: "one",
          set: VAPID_PUBLIC_KEY_SETTING,
          missing: VAPID_PRIVATE_KEY_SETTING,
        }
      : {
          state: "one",
          set: VAPID_PRIVATE_KEY_SETTING,
          missing: VAPID_PUBLIC_KEY_SETTING,
        };
  }

  /*
   * The pair to push with: the environment's when it sets both keys, else
   * the installation's own once it is loaded, else none. Read per call
   * rather than captured, so the moment the installation's pair is loaded
   * every sender, the setup checklist and env.js use it.
   */
  public static get(): VapidKeyPair | null {
    const environment: VapidEnvironmentKeys = VapidKeys.readEnvironment();

    if (environment.state === "both") {
      return environment.keyPair;
    }

    if (environment.state === "neither") {
      return VapidKeys.installationKeyPair;
    }

    return null;
  }

  // The public key browsers subscribe with, or null when there is no pair.
  public static getPublicKey(): string | null {
    return VapidKeys.get()?.publicKey || null;
  }

  // Whether the server can push to a browser: it has a pair.
  public static isSetUp(): boolean {
    return VapidKeys.get() !== null;
  }

  /*
   * Pushes with the installation's own pair from now on, while the
   * environment sets neither key. Refuses a pair that is not one, so a
   * damaged or hand-edited row never signs a push no browser takes.
   */
  public static useInstallationKeys(keyPair: VapidKeyPair): void {
    if (!VapidKeys.isKeyPair(keyPair)) {
      throw new Error(
        "The stored browser push key pair is not a P-256 key pair, so OneUptime will not push to browsers with it.",
      );
    }

    VapidKeys.installationKeyPair = {
      publicKey: keyPair.publicKey,
      privateKey: keyPair.privateKey,
    };
  }

  // Forgets the installation's pair. For tests.
  public static forgetInstallationKeysForTests(): void {
    VapidKeys.installationKeyPair = null;
  }

  /*
   * A new P-256 pair from the CSPRNG, as `npx web-push generate-vapid-keys`
   * makes one: the uncompressed public point and the private scalar, each
   * padded to its full length.
   */
  public static generateKeyPair(): VapidKeyPair {
    const curve: crypto.ECDH = crypto.createECDH(CURVE);

    curve.generateKeys();

    return {
      publicKey: toBase64Url(padded(curve.getPublicKey(), PUBLIC_KEY_BYTES)),
      privateKey: toBase64Url(padded(curve.getPrivateKey(), PRIVATE_KEY_BYTES)),
    };
  }

  /*
   * Whether `keyPair` is a P-256 pair web-push signs with: a 65-byte
   * uncompressed point and a 32-byte scalar, in URL-safe base64 without
   * padding, the point being the scalar's own.
   */
  public static isKeyPair(keyPair: unknown): keyPair is VapidKeyPair {
    if (!keyPair || typeof keyPair !== "object") {
      return false;
    }

    const { publicKey, privateKey } = keyPair as {
      publicKey?: unknown;
      privateKey?: unknown;
    };

    if (typeof publicKey !== "string" || typeof privateKey !== "string") {
      return false;
    }

    const publicBytes: Buffer | null = fromBase64Url(publicKey);
    const privateBytes: Buffer | null = fromBase64Url(privateKey);

    if (
      !publicBytes ||
      !privateBytes ||
      publicBytes.length !== PUBLIC_KEY_BYTES ||
      publicBytes[0] !== UNCOMPRESSED_POINT_PREFIX ||
      privateBytes.length !== PRIVATE_KEY_BYTES
    ) {
      return false;
    }

    try {
      const curve: crypto.ECDH = crypto.createECDH(CURVE);

      curve.setPrivateKey(privateBytes);

      return padded(curve.getPublicKey(), PUBLIC_KEY_BYTES).equals(publicBytes);
    } catch {
      // Not a scalar of the curve: zero, or not below its order.
      return false;
    }
  }
}
