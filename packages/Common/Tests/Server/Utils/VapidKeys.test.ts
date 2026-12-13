import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import crypto from "crypto";
import webpush from "web-push";

/*
 * THE KEY PAIR THE SERVER PUSHES TO BROWSERS WITH (#12843).
 *
 * VAPID_PUBLIC_KEY and VAPID_PRIVATE_KEY when both are set; the
 * installation's own pair, made and kept in Postgres, when neither is; and
 * none when only one is, as a pair made here would not be the set key's
 * own. The pairs made are ones web-push signs with, and a pair that is not
 * one is refused rather than pushed with. The environment is stood in for.
 */

const mockEnv: {
  publicKey: string | undefined;
  privateKey: string | undefined;
} = { publicKey: undefined, privateKey: undefined };

jest.mock("../../../Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../Server/EnvironmentConfig",
  ) as Record<string, unknown>;
  const mocked: Record<string, unknown> = { ...actual };

  Object.defineProperty(mocked, "VapidPublicKey", {
    get: (): string | undefined => {
      return mockEnv.publicKey;
    },
  });
  Object.defineProperty(mocked, "VapidPrivateKey", {
    get: (): string | undefined => {
      return mockEnv.privateKey;
    },
  });

  return mocked;
});

import VapidKeys, {
  VAPID_PRIVATE_KEY_SETTING,
  VAPID_PUBLIC_KEY_SETTING,
  VapidKeyPair,
} from "../../../Server/Utils/VapidKeys";

const BASE64URL: RegExp = /^[A-Za-z0-9_-]+$/;

// Two pairs, made once: one set in the environment, one the installation's.
const ENVIRONMENT_PAIR: VapidKeyPair = VapidKeys.generateKeyPair();
const INSTALLATION_PAIR: VapidKeyPair = VapidKeys.generateKeyPair();

/*
 * A pair whose public key has a character that base64url and standard base64
 * write differently (- or _), so writing it in standard base64 changes it.
 * About one generated pair in 60 has neither, in either key.
 */
const pairWithUrlSafeCharacters: () => VapidKeyPair = (): VapidKeyPair => {
  for (let attempt: number = 0; attempt < 1000; attempt++) {
    const pair: VapidKeyPair = VapidKeys.generateKeyPair();

    if (/[-_]/.test(pair.publicKey)) {
      return pair;
    }
  }

  throw new Error("No generated public key had a - or _ in 1000 tries.");
};

const URL_SAFE_PAIR: VapidKeyPair = pairWithUrlSafeCharacters();

beforeEach(() => {
  mockEnv.publicKey = undefined;
  mockEnv.privateKey = undefined;
  VapidKeys.forgetInstallationKeysForTests();
});

afterEach(() => {
  VapidKeys.forgetInstallationKeysForTests();
});

describe("a pair VapidKeys makes", () => {
  test("is a P-256 pair as web-push takes it: the 65-byte point and the 32-byte scalar, URL-safe base64 without padding", () => {
    const pair: VapidKeyPair = VapidKeys.generateKeyPair();

    expect(pair.publicKey).toMatch(BASE64URL);
    expect(pair.privateKey).toMatch(BASE64URL);
    expect(Buffer.from(pair.publicKey, "base64url")).toHaveLength(65);
    expect(Buffer.from(pair.publicKey, "base64url")[0]).toBe(0x04);
    expect(Buffer.from(pair.privateKey, "base64url")).toHaveLength(32);
    expect(VapidKeys.isKeyPair(pair)).toBe(true);
  });

  test("is new every time", () => {
    expect(INSTALLATION_PAIR.publicKey).not.toBe(ENVIRONMENT_PAIR.publicKey);
    expect(INSTALLATION_PAIR.privateKey).not.toBe(ENVIRONMENT_PAIR.privateKey);
  });

  test("signs a push web-push's way, with a signature its public key verifies", () => {
    const headers: { Authorization: string } = webpush.getVapidHeaders(
      "https://fcm.googleapis.com",
      "https://oneuptime.example.com",
      INSTALLATION_PAIR.publicKey,
      INSTALLATION_PAIR.privateKey,
      "aes128gcm",
    );
    const match: RegExpMatchArray | null = headers.Authorization.match(
      /^vapid t=([^,]+), k=(.+)$/,
    );

    expect(match).not.toBeNull();
    expect(match![2]).toBe(INSTALLATION_PAIR.publicKey);

    const [header, payload, signature] = match![1]!.split(".") as [
      string,
      string,
      string,
    ];
    const point: Buffer = Buffer.from(INSTALLATION_PAIR.publicKey, "base64url");
    const publicKey: crypto.KeyObject = crypto.createPublicKey({
      key: {
        kty: "EC",
        crv: "P-256",
        x: point.subarray(1, 33).toString("base64url"),
        y: point.subarray(33).toString("base64url"),
      },
      format: "jwk",
    });

    expect(
      crypto.verify(
        "sha256",
        Buffer.from(`${header}.${payload}`),
        { key: publicKey, dsaEncoding: "ieee-p1363" },
        Buffer.from(signature, "base64url"),
      ),
    ).toBe(true);
  });
});

describe("a pair VapidKeys refuses", () => {
  test.each([
    ["nothing", null],
    ["a key alone", { publicKey: ENVIRONMENT_PAIR.publicKey }],
    [
      "halves of two pairs",
      {
        publicKey: ENVIRONMENT_PAIR.publicKey,
        privateKey: INSTALLATION_PAIR.privateKey,
      },
    ],
    [
      "a padded key",
      {
        publicKey: `${ENVIRONMENT_PAIR.publicKey}=`,
        privateKey: ENVIRONMENT_PAIR.privateKey,
      },
    ],
    [
      "a key in standard base64",
      {
        publicKey: URL_SAFE_PAIR.publicKey
          .replace(/-/g, "+")
          .replace(/_/g, "/"),
        privateKey: URL_SAFE_PAIR.privateKey
          .replace(/-/g, "+")
          .replace(/_/g, "/"),
      },
    ],
    [
      "a point too short",
      {
        publicKey: ENVIRONMENT_PAIR.publicKey.slice(0, 80),
        privateKey: ENVIRONMENT_PAIR.privateKey,
      },
    ],
    [
      "a scalar of zero",
      {
        publicKey: ENVIRONMENT_PAIR.publicKey,
        privateKey: Buffer.alloc(32).toString("base64url"),
      },
    ],
    [
      "a scalar beyond the curve's order",
      {
        publicKey: ENVIRONMENT_PAIR.publicKey,
        privateKey: Buffer.alloc(32, 0xff).toString("base64url"),
      },
    ],
    ["keys that are not text", { publicKey: 1, privateKey: 2 }],
  ])("%s", (_: string, keyPair: unknown) => {
    expect(VapidKeys.isKeyPair(keyPair)).toBe(false);
    expect(() => {
      VapidKeys.useInstallationKeys(keyPair as VapidKeyPair);
    }).toThrow(
      "The stored browser push key pair is not a P-256 key pair, so OneUptime will not push to browsers with it.",
    );
    expect(VapidKeys.get()).toBeNull();
  });
});

describe("the pair the server pushes with", () => {
  test("is VAPID_PUBLIC_KEY with VAPID_PRIVATE_KEY when both are set, trimmed, even with a pair of the installation's own", () => {
    mockEnv.publicKey = ` ${ENVIRONMENT_PAIR.publicKey}\n`;
    mockEnv.privateKey = ENVIRONMENT_PAIR.privateKey;
    VapidKeys.useInstallationKeys(INSTALLATION_PAIR);

    expect(VapidKeys.readEnvironment()).toEqual({
      state: "both",
      keyPair: ENVIRONMENT_PAIR,
    });
    expect(VapidKeys.get()).toEqual(ENVIRONMENT_PAIR);
    expect(VapidKeys.getPublicKey()).toBe(ENVIRONMENT_PAIR.publicKey);
    expect(VapidKeys.isSetUp()).toBe(true);
  });

  test("is the installation's own once it is loaded, while neither key is set", () => {
    mockEnv.publicKey = " ";

    expect(VapidKeys.readEnvironment()).toEqual({ state: "neither" });
    expect(VapidKeys.get()).toBeNull();
    expect(VapidKeys.getPublicKey()).toBeNull();
    expect(VapidKeys.isSetUp()).toBe(false);

    VapidKeys.useInstallationKeys(INSTALLATION_PAIR);

    expect(VapidKeys.get()).toEqual(INSTALLATION_PAIR);
    expect(VapidKeys.getPublicKey()).toBe(INSTALLATION_PAIR.publicKey);
    expect(VapidKeys.isSetUp()).toBe(true);
  });

  test.each([
    [
      "the public key",
      { publicKey: "set", privateKey: undefined },
      { set: VAPID_PUBLIC_KEY_SETTING, missing: VAPID_PRIVATE_KEY_SETTING },
    ],
    [
      "the private key",
      { publicKey: undefined, privateKey: "set" },
      { set: VAPID_PRIVATE_KEY_SETTING, missing: VAPID_PUBLIC_KEY_SETTING },
    ],
  ])(
    "is none with only %s set, whatever the installation has",
    (
      _: string,
      environment: {
        publicKey: string | undefined;
        privateKey: string | undefined;
      },
      names: { set: string; missing: string },
    ) => {
      mockEnv.publicKey = environment.publicKey;
      mockEnv.privateKey = environment.privateKey;
      VapidKeys.useInstallationKeys(INSTALLATION_PAIR);

      expect(VapidKeys.readEnvironment()).toEqual({ state: "one", ...names });
      expect(VapidKeys.get()).toBeNull();
      expect(VapidKeys.getPublicKey()).toBeNull();
      expect(VapidKeys.isSetUp()).toBe(false);
    },
  );

  test("is none again once the installation's pair is forgotten", () => {
    VapidKeys.useInstallationKeys(INSTALLATION_PAIR);
    VapidKeys.forgetInstallationKeysForTests();

    expect(VapidKeys.get()).toBeNull();
  });
});
