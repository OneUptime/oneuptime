import FirstAdminSetupToken, {
  SETUP_TOKEN_SETTING,
} from "../../../../Server/Utils/FirstAdmin/FirstAdminSetupToken";
import TokenSigningKey from "../../../../Server/Utils/TokenSigningKey";
import URL from "../../../../Types/API/URL";
import {
  FIRST_ADMIN_SETUP_MESSAGES,
  SETUP_TOKEN_MAX_LENGTH,
  readSetupToken,
} from "../../../../Types/Accounts/FirstAdminSetup";
import crypto from "crypto";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * The setup token of a self-hosted server (#12837): what the sign-up that
 * creates its first account, its admin, must carry. ONEUPTIME_SETUP_TOKEN
 * when it is the server's own; otherwise one derived from the key the
 * installation signs its tokens with - the same in every process that has
 * loaded that key, and never a value anybody else knows.
 */

const ENVIRONMENT_NAMES: Array<string> = [
  SETUP_TOKEN_SETTING,
  "HOST",
  "HTTP_PROTOCOL",
];

let environmentBefore: Record<string, string | undefined> = {};

beforeEach(() => {
  environmentBefore = {};

  for (const name of ENVIRONMENT_NAMES) {
    environmentBefore[name] = process.env[name];
    delete process.env[name];
  }
});

afterEach(() => {
  for (const name of ENVIRONMENT_NAMES) {
    if (environmentBefore[name] === undefined) {
      delete process.env[name];
    } else {
      process.env[name] = environmentBefore[name];
    }
  }

  jest.restoreAllMocks();
});

describe("ONEUPTIME_SETUP_TOKEN", () => {
  test("is the token when it is the server's own, without the whitespace around it", () => {
    process.env[SETUP_TOKEN_SETTING] = "  a-token-of-its-own\n";

    expect(FirstAdminSetupToken.getConfiguredToken()).toBe(
      "a-token-of-its-own",
    );
    expect(FirstAdminSetupToken.getToken()).toBe("a-token-of-its-own");
    expect(FirstAdminSetupToken.isKnown()).toBe(true);
  });

  test.each([
    ["unset", undefined],
    ["blank", "   "],
    ["config.example.env's placeholder", "please-change-this-to-random-value"],
    ["the old fallback", "secret"],
    ["longer than any sign-up sends", "x".repeat(SETUP_TOKEN_MAX_LENGTH + 1)],
  ])(
    "%s is no token of the server's own",
    (_name: string, value: string | undefined) => {
      if (value !== undefined) {
        process.env[SETUP_TOKEN_SETTING] = value;
      }

      expect(FirstAdminSetupToken.getConfiguredToken()).toBeNull();
      expect(FirstAdminSetupToken.getToken()).not.toBe(value);
      expect(FirstAdminSetupToken.matches(value)).toBe(false);
    },
  );
});

describe("the installation's own token", () => {
  test("is derived from the installation's signing key for this purpose alone: 128 bits, in hex", () => {
    const token: string = FirstAdminSetupToken.getToken();
    const expected: string = crypto
      .createHmac("sha256", TokenSigningKey.get())
      .update("oneuptime-first-admin-setup-token")
      .digest()
      .subarray(0, 16)
      .toString("hex");

    expect(token).toBe(expected);
    expect(token).toMatch(/^[0-9a-f]{32}$/);
    // Never the cluster key or any other key derived from the same one.
    expect(token).not.toBe(
      TokenSigningKey.deriveKey("oneuptime-installation-cluster-key")
        .subarray(0, 16)
        .toString("hex"),
    );
  });

  test("is the same at every call, so every process that loaded the key takes the same one", () => {
    expect(FirstAdminSetupToken.getToken()).toBe(
      FirstAdminSetupToken.getToken(),
    );
  });

  test("is known only to a process that signs with the installation's key", () => {
    jest
      .spyOn(TokenSigningKey, "isEncryptionSecretUsed")
      .mockReturnValue(false);
    const loaded: SpyInstance<typeof TokenSigningKey.isInstallationKeyLoaded> =
      jest
        .spyOn(TokenSigningKey, "isInstallationKeyLoaded")
        .mockReturnValue(false);

    // The migrate Job, or a script: its own random key, which nobody else has.
    expect(FirstAdminSetupToken.isKnown()).toBe(false);

    loaded.mockReturnValue(true);
    expect(FirstAdminSetupToken.isKnown()).toBe(true);
  });
});

describe("matches", () => {
  beforeEach(() => {
    process.env[SETUP_TOKEN_SETTING] = "the-servers-setup-token";
  });

  test("the token, as typed or pasted", () => {
    expect(FirstAdminSetupToken.matches("the-servers-setup-token")).toBe(true);
    expect(FirstAdminSetupToken.matches(" the-servers-setup-token\n")).toBe(
      true,
    );
  });

  test.each([
    ["nothing", undefined],
    ["null", null],
    ["an empty token", ""],
    ["a part of it", "the-servers-setup"],
    ["more than it", "the-servers-setup-token-and-more"],
    ["another case", "THE-SERVERS-SETUP-TOKEN"],
    ["a token too long to be one", "x".repeat(SETUP_TOKEN_MAX_LENGTH + 1)],
  ])("never %s", (_name: string, candidate: string | null | undefined) => {
    expect(FirstAdminSetupToken.matches(candidate)).toBe(false);
  });

  test("a sign-up told what to do: open the link, or print it again", () => {
    expect(() => {
      FirstAdminSetupToken.assertMatches(undefined);
    }).toThrow(FIRST_ADMIN_SETUP_MESSAGES.setupTokenMissing);
    expect(() => {
      FirstAdminSetupToken.assertMatches("   ");
    }).toThrow(FIRST_ADMIN_SETUP_MESSAGES.setupTokenMissing);
    expect(() => {
      FirstAdminSetupToken.assertMatches("a-guess");
    }).toThrow(FIRST_ADMIN_SETUP_MESSAGES.setupTokenWrong);
    expect(() => {
      FirstAdminSetupToken.assertMatches("the-servers-setup-token");
    }).not.toThrow();
  });

  test("neither refusal says what the token is", () => {
    for (const message of Object.values(FIRST_ADMIN_SETUP_MESSAGES)) {
      expect(message).not.toContain("the-servers-setup-token");
      expect(message).toMatch(/^[A-Z].*\.$/);
    }
  });
});

describe("the setup link", () => {
  test("is the register page at the server's address, with the token", async () => {
    process.env[SETUP_TOKEN_SETTING] = "the-servers-setup-token";
    process.env["HOST"] = "oneuptime.example.com";
    process.env["HTTP_PROTOCOL"] = "https";

    const link: URL | null = await FirstAdminSetupToken.getSetupLink();

    expect(link?.toString()).toBe(
      "https://oneuptime.example.com/accounts/register?setup=the-servers-setup-token",
    );
  });

  test("keeps HOST's port, over http", async () => {
    process.env[SETUP_TOKEN_SETTING] = "the-servers-setup-token";
    process.env["HOST"] = "localhost:8080";

    const link: URL | null = await FirstAdminSetupToken.getSetupLink();

    expect(link?.toString()).toBe(
      "http://localhost:8080/accounts/register?setup=the-servers-setup-token",
    );
  });

  test("a token the operator chose is written so the link still opens", async () => {
    process.env[SETUP_TOKEN_SETTING] = "a token&with=symbols";
    process.env["HOST"] = "oneuptime.example.com";

    const link: URL | null = await FirstAdminSetupToken.getSetupLink();
    const parsed: globalThis.URL = new globalThis.URL(link!.toString());

    expect(parsed.searchParams.get("setup")).toBe("a token&with=symbols");
  });

  test("is none in a process that does not know the token", async () => {
    jest
      .spyOn(TokenSigningKey, "isEncryptionSecretUsed")
      .mockReturnValue(false);
    jest
      .spyOn(TokenSigningKey, "isInstallationKeyLoaded")
      .mockReturnValue(false);

    await expect(FirstAdminSetupToken.getSetupLink()).resolves.toBeNull();
  });
});

describe("readSetupToken: what a sign-up's miscDataProps carry", () => {
  test("the token, without the whitespace around it", () => {
    expect(readSetupToken({ setupToken: " abc\n" })).toBe("abc");
  });

  test.each([
    ["no miscDataProps", undefined],
    ["no token", {}],
    ["a token that is not text", { setupToken: 42 }],
    ["an empty token", { setupToken: "  " }],
    [
      "a token too long to be one",
      { setupToken: "x".repeat(SETUP_TOKEN_MAX_LENGTH + 1) },
    ],
  ])("none for %s", (_name: string, miscDataProps: any) => {
    expect(readSetupToken(miscDataProps)).toBeUndefined();
  });
});
