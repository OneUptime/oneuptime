import { afterEach, describe, expect, it, jest } from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import fs from "fs";
import path from "path";

/*
 * The environment knobs the on-call calendar feeds read at boot, plus the
 * ENCRYPTION_SECRET boot warning that ships with them (the feed tokens are
 * one more thing that secret protects).
 *
 * EnvironmentConfig reads process.env at module load, so every case here
 * sets the environment, resets the module registry and imports afresh.
 */

interface EnvironmentConfigShape {
  DisableOnCallCalendarFeed: boolean;
  OnCallCalendarFeedRateLimitWindowSeconds: number;
  OnCallCalendarFeedRateLimitPerTokenPerWindow: number;
  OnCallCalendarFeedRateLimitPerIpPerWindow: number;
  IsEncryptionSecretInsecure: boolean;
  InsecureEncryptionSecretValues: Array<string>;
  EncryptionSecretWarning: string | null;
}

/* <repo>/Common/Tests/Server -> <repo> */
const REPO_ROOT: string = path.resolve(__dirname, "../../../..");

/*
 * The value config.example.env ships for a variable. README's Docker Compose
 * install is `cp config.example.env config.env`, and docker-compose.base.yml
 * passes ENCRYPTION_SECRET through with no default, so whatever this file
 * ships is what a stock self-hosted install actually encrypts with.
 */
function readExampleEnvValue(name: string): string {
  const example: string = fs.readFileSync(
    path.join(REPO_ROOT, "config.example.env"),
    "utf8",
  );

  const match: RegExpMatchArray | null = example.match(
    new RegExp(`^${name}=(.*)$`, "m"),
  );

  return (match?.[1] || "").trim();
}

const MANAGED_KEYS: Array<string> = [
  "DISABLE_ON_CALL_CALENDAR_FEED",
  "ON_CALL_CALENDAR_FEED_RATE_LIMIT_WINDOW_SECONDS",
  "ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW",
  "ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_IP_PER_WINDOW",
  "ENCRYPTION_SECRET",
];

const originalEnv: NodeJS.ProcessEnv = { ...process.env };

async function load(
  overrides: Record<string, string | undefined>,
): Promise<EnvironmentConfigShape> {
  for (const key of MANAGED_KEYS) {
    delete process.env[key];
  }

  for (const [key, value] of Object.entries(overrides)) {
    if (value === undefined) {
      delete process.env[key];
    } else {
      process.env[key] = value;
    }
  }

  jest.resetModules();

  return (await import(
    "../../Server/EnvironmentConfig"
  )) as unknown as EnvironmentConfigShape;
}

afterEach(() => {
  process.env = { ...originalEnv };
  jest.resetModules();
});

describe("DISABLE_ON_CALL_CALENDAR_FEED", () => {
  it("is off by default", async () => {
    const config: EnvironmentConfigShape = await load({});

    expect(config.DisableOnCallCalendarFeed).toBe(false);
  });

  it("is on for the literal true", async () => {
    const config: EnvironmentConfigShape = await load({
      DISABLE_ON_CALL_CALENDAR_FEED: "true",
    });

    expect(config.DisableOnCallCalendarFeed).toBe(true);
  });

  /*
   * An operator who writes TRUE means it: the feeds answer 503, as they do
   * for true (#12876).
   */
  it("is on for true in any case, trimmed", async () => {
    for (const value of ["TRUE", "True", " true"]) {
      const config: EnvironmentConfigShape = await load({
        DISABLE_ON_CALL_CALENDAR_FEED: value,
      });

      expect(config.DisableOnCallCalendarFeed).toBe(true);
    }
  });

  it("is off for false, blank, and anything that is not true or false", async () => {
    const warnSpy: SpyInstance<typeof console.warn> = jest
      .spyOn(console, "warn")
      .mockImplementation((): void => {});

    try {
      for (const value of ["false", "FALSE", "", "1", "yes"]) {
        const config: EnvironmentConfigShape = await load({
          DISABLE_ON_CALL_CALENDAR_FEED: value,
        });

        expect(config.DisableOnCallCalendarFeed).toBe(false);
      }

      // 1 and yes are not read as true, and are said rather than ignored.
      expect(
        warnSpy.mock.calls
          .map((call: Array<unknown>): string => {
            return String(call[0]);
          })
          .filter((line: string): boolean => {
            return line.includes("DISABLE_ON_CALL_CALENDAR_FEED=");
          }),
      ).toEqual([
        expect.stringContaining('DISABLE_ON_CALL_CALENDAR_FEED="1"'),
        expect.stringContaining('DISABLE_ON_CALL_CALENDAR_FEED="yes"'),
      ]);
    } finally {
      warnSpy.mockRestore();
    }
  });
});

describe("ON_CALL_CALENDAR_FEED_RATE_LIMIT_*", () => {
  it("defaults to a 60 second window, 60 per token and 3000 per address", async () => {
    const config: EnvironmentConfigShape = await load({});

    expect(config.OnCallCalendarFeedRateLimitWindowSeconds).toBe(60);
    expect(config.OnCallCalendarFeedRateLimitPerTokenPerWindow).toBe(60);
    expect(config.OnCallCalendarFeedRateLimitPerIpPerWindow).toBe(3000);
  });

  it("reads each value independently", async () => {
    const config: EnvironmentConfigShape = await load({
      ON_CALL_CALENDAR_FEED_RATE_LIMIT_WINDOW_SECONDS: "120",
      ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW: "10",
      ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_IP_PER_WINDOW: "500",
    });

    expect(config.OnCallCalendarFeedRateLimitWindowSeconds).toBe(120);
    expect(config.OnCallCalendarFeedRateLimitPerTokenPerWindow).toBe(10);
    expect(config.OnCallCalendarFeedRateLimitPerIpPerWindow).toBe(500);
  });

  it("tolerates surrounding whitespace", async () => {
    const config: EnvironmentConfigShape = await load({
      ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW: "  25 ",
    });

    expect(config.OnCallCalendarFeedRateLimitPerTokenPerWindow).toBe(25);
  });

  it("treats a blank value as unset (compose passes ${VAR:-} through)", async () => {
    const config: EnvironmentConfigShape = await load({
      ON_CALL_CALENDAR_FEED_RATE_LIMIT_WINDOW_SECONDS: "",
      ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW: "   ",
      ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_IP_PER_WINDOW: "",
    });

    expect(config.OnCallCalendarFeedRateLimitWindowSeconds).toBe(60);
    expect(config.OnCallCalendarFeedRateLimitPerTokenPerWindow).toBe(60);
    expect(config.OnCallCalendarFeedRateLimitPerIpPerWindow).toBe(3000);
  });

  it("falls back to the default for anything that is not a positive whole number", async () => {
    for (const bad of [
      "0",
      "-5",
      "1.5",
      "abc",
      "NaN",
      "Infinity",
      "1e3x",
      "60s",
    ]) {
      const config: EnvironmentConfigShape = await load({
        ON_CALL_CALENDAR_FEED_RATE_LIMIT_WINDOW_SECONDS: bad,
        ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW: bad,
        ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_IP_PER_WINDOW: bad,
      });

      expect(config.OnCallCalendarFeedRateLimitWindowSeconds).toBe(60);
      expect(config.OnCallCalendarFeedRateLimitPerTokenPerWindow).toBe(60);
      expect(config.OnCallCalendarFeedRateLimitPerIpPerWindow).toBe(3000);
    }
  });

  it("does not round a fractional value into something the operator did not ask for", async () => {
    const config: EnvironmentConfigShape = await load({
      ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_IP_PER_WINDOW: "2999.9",
    });

    expect(config.OnCallCalendarFeedRateLimitPerIpPerWindow).toBe(3000);
  });

  it("accepts a large but finite value", async () => {
    const config: EnvironmentConfigShape = await load({
      ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_IP_PER_WINDOW: "1000000",
    });

    expect(config.OnCallCalendarFeedRateLimitPerIpPerWindow).toBe(1000000);
  });
});

describe("ENCRYPTION_SECRET boot warning", () => {
  it("warns when the secret is unset", async () => {
    const config: EnvironmentConfigShape = await load({
      ENCRYPTION_SECRET: undefined,
    });

    expect(config.IsEncryptionSecretInsecure).toBe(true);
    expect(config.EncryptionSecretWarning).toEqual(expect.any(String));
  });

  it('warns when the secret is the code fallback "secret"', async () => {
    const config: EnvironmentConfigShape = await load({
      ENCRYPTION_SECRET: "secret",
    });

    expect(config.IsEncryptionSecretInsecure).toBe(true);
    expect(config.EncryptionSecretWarning).not.toBeNull();
  });

  it("warns for the placeholder config.example.env ships", async () => {
    /*
     * The stock Docker Compose install never sees the string "secret": it
     * copies config.example.env, which sets the placeholder below. Before this
     * case the warning stayed silent on the single most common insecure
     * configuration there is.
     */
    const config: EnvironmentConfigShape = await load({
      ENCRYPTION_SECRET: "please-change-this-to-random-value",
    });

    expect(config.IsEncryptionSecretInsecure).toBe(true);
    expect(config.EncryptionSecretWarning).not.toBeNull();
  });

  it("warns for whatever config.example.env actually ships today", async () => {
    /*
     * Drift guard: change the placeholder in config.example.env and this fails
     * until the insecure-value list learns about the new one.
     */
    const shipped: string = readExampleEnvValue("ENCRYPTION_SECRET");

    expect(shipped.length).toBeGreaterThan(0);

    const config: EnvironmentConfigShape = await load({
      ENCRYPTION_SECRET: shipped,
    });

    expect({ shipped, insecure: config.IsEncryptionSecretInsecure }).toEqual({
      shipped,
      insecure: true,
    });
  });

  it("warns for a half-edited placeholder", async () => {
    /*
     * An operator who appended to the placeholder rather than replacing it is
     * still running a key that starts with a public string.
     */
    for (const value of [
      "please-change-this-to-random-value-2",
      "please-change-this",
    ]) {
      const config: EnvironmentConfigShape = await load({
        ENCRYPTION_SECRET: value,
      });

      expect({ value, insecure: config.IsEncryptionSecretInsecure }).toEqual({
        value,
        insecure: true,
      });
    }
  });

  it("lists both shipped placeholders, so callers can name them", async () => {
    const config: EnvironmentConfigShape = await load({});

    expect(config.InsecureEncryptionSecretValues).toEqual([
      "secret",
      "please-change-this-to-random-value",
    ]);
  });

  it("warns when the secret is blank or whitespace", async () => {
    for (const value of ["", "   ", "\t"]) {
      const config: EnvironmentConfigShape = await load({
        ENCRYPTION_SECRET: value,
      });

      expect(config.IsEncryptionSecretInsecure).toBe(true);
    }
  });

  it("warns when a placeholder is padded with whitespace", async () => {
    for (const value of [" secret ", " please-change-this-to-random-value "]) {
      const config: EnvironmentConfigShape = await load({
        ENCRYPTION_SECRET: value,
      });

      expect({ value, insecure: config.IsEncryptionSecretInsecure }).toEqual({
        value,
        insecure: true,
      });
    }
  });

  it("is silent for a real secret", async () => {
    const config: EnvironmentConfigShape = await load({
      ENCRYPTION_SECRET: "b2f0c1e9d8a7f6e5d4c3b2a1908f7e6d5c4b3a2918f7e6d5",
    });

    expect(config.IsEncryptionSecretInsecure).toBe(false);
    expect(config.EncryptionSecretWarning).toBeNull();
  });

  it("is case-sensitive about the placeholder, since the encryption key is", async () => {
    /*
     * "Secret" is a different (still terrible) key; the warning is about the
     * exact values the repository ships, which are what an attacker would try
     * first. Anything else is the operator's own choice.
     */
    for (const value of ["Secret", "Please-Change-This-To-Random-Value"]) {
      const config: EnvironmentConfigShape = await load({
        ENCRYPTION_SECRET: value,
      });

      expect({ value, insecure: config.IsEncryptionSecretInsecure }).toEqual({
        value,
        insecure: false,
      });
    }
  });

  it("says what is at stake and what to do, without echoing any secret", async () => {
    const config: EnvironmentConfigShape = await load({
      ENCRYPTION_SECRET: "secret",
    });

    const warning: string = config.EncryptionSecretWarning || "";

    expect(warning).toContain("ENCRYPTION_SECRET");
    expect(warning).toMatch(/encrypted/i);
    expect(warning).toMatch(/calendar feed/i);
    expect(warning).toMatch(/config\.env|Helm/);
    /*
     * It names both shipped placeholders in quotes as a fact, never an
     * operator's own value. An operator who reads "secret" alone and sees the
     * compose placeholder in their config.env would wrongly conclude the
     * warning is not about them.
     */
    expect(warning).toContain('"secret"');
    expect(warning).toContain('"please-change-this-to-random-value"');
    expect(warning).toContain("config.example.env");
    expect(warning).not.toContain("b2f0c1e9");
  });

  it("says that sign-in tokens are not signed with the shipped value", async () => {
    /*
     * The operator who reads this after an upgrade signed everybody out once
     * should learn why: tokens moved to a key of the installation's own
     * (TokenSigningKey), while the stored secrets stay on this one.
     */
    const config: EnvironmentConfigShape = await load({
      ENCRYPTION_SECRET: "please-change-this-to-random-value",
    });

    const warning: string = config.EncryptionSecretWarning || "";

    expect(warning).toContain(
      "Sign-in and other tokens are not signed with it",
    );
    expect(warning).toContain(
      "a random key it generated for this installation and keeps in the database",
    );
  });

  it("still exposes a usable EncryptionSecret when warning, so nothing refuses to boot", async () => {
    const config: EnvironmentConfigShape & {
      EncryptionSecret: { toString: () => string };
    } = (await load({
      ENCRYPTION_SECRET: undefined,
    })) as EnvironmentConfigShape & {
      EncryptionSecret: { toString: () => string };
    };

    expect(config.EncryptionSecret.toString()).toBe("secret");
    expect(config.IsEncryptionSecretInsecure).toBe(true);
  });
});
