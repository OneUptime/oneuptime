import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import type { EnvironmentConfigWarning } from "../../../Server/EnvironmentConfig";

/*
 * The sign-in limits' settings are read by parseIntEnvVar (#12876): a value
 * written 15m used to be read by parseInt as 15 - a tenth of the default
 * budget for every address, without a word. It now keeps the default, and
 * is said in the log and on the Health page (Environment configuration).
 *
 * The limits are read at module load, so every case sets the environment,
 * resets the module registry and imports afresh.
 */

jest.mock("../../../Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: jest.fn(),
      isConnected: jest.fn(),
    },
  };
});

jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn().mockReturnValue({}),
  };
});

const SETTING: string = "IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW";
const DEFAULT_PER_IP_LIMIT: number = 150;

interface Loaded {
  perIpLimit: number;
  warnings: Array<EnvironmentConfigWarning>;
}

const originalValue: string | undefined = process.env[SETTING];
let warnSpy: SpyInstance<typeof console.warn> | null = null;

async function load(value: string): Promise<Loaded> {
  process.env[SETTING] = value;
  jest.resetModules();
  warnSpy = jest.spyOn(console, "warn").mockImplementation((): void => {});

  const rateLimit: typeof import("../../../Server/Middleware/IdentityRateLimit") =
    await import("../../../Server/Middleware/IdentityRateLimit");
  const config: typeof import("../../../Server/EnvironmentConfig") =
    await import("../../../Server/EnvironmentConfig");

  return {
    perIpLimit: rateLimit.default.getBucketConfig(
      rateLimit.IdentityRateLimitBucket.Login,
    ).perIpLimit,
    warnings: config
      .getEnvironmentConfigWarnings()
      .filter((warning: EnvironmentConfigWarning): boolean => {
        return warning.envVar === SETTING;
      }),
  };
}

afterEach(() => {
  warnSpy?.mockRestore();
  warnSpy = null;

  if (originalValue === undefined) {
    delete process.env[SETTING];
  } else {
    process.env[SETTING] = originalValue;
  }

  jest.resetModules();
});

describe("IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW", () => {
  test("15m is refused with a warning, not read as 15", async () => {
    const loaded: Loaded = await load("15m");

    expect(loaded.perIpLimit).toBe(DEFAULT_PER_IP_LIMIT);
    expect(loaded.warnings).toEqual([
      expect.objectContaining({
        envVar: SETTING,
        rawValue: "15m",
        fallbackValue: DEFAULT_PER_IP_LIMIT,
      }),
    ]);
  });

  test("a whole number is read as it is written, without a word", async () => {
    const loaded: Loaded = await load("40");

    expect(loaded.perIpLimit).toBe(40);
    expect(loaded.warnings).toEqual([]);
  });
});
