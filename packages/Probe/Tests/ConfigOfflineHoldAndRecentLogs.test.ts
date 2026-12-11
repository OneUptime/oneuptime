import {
  afterAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";
import type { EnvironmentConfigWarning } from "Common/Server/EnvironmentConfig";

/*
 * PROBE_HOLD_RESULTS_WHEN_OFFLINE and PROBE_SEND_RECENT_LOGS (#12957, #12964,
 * #13081).
 *
 * Docker Compose passes `${GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE:-}` and
 * `${GLOBAL_PROBE_1_SEND_RECENT_LOGS:-}` to probe-1 (and the same for
 * probe-2), so when config.env leaves them empty the probe receives "" rather
 * than undefined. Both must keep their default of true without a warning on
 * unset or "", turn off on "false" (case-insensitively), stay on for "true",
 * and fall back to true with a warning on an unreadable value.
 */

type ConfigModule = {
  PROBE_HOLD_RESULTS_WHEN_OFFLINE: boolean;
  PROBE_SEND_RECENT_LOGS: boolean;
};

type EnvParseModule = {
  ENVIRONMENT_CONFIG_WARNINGS: Array<EnvironmentConfigWarning>;
};

const ENVIRONMENT_KEYS: Array<string> = [
  "ONEUPTIME_URL",
  "PROBE_KEY",
  "PROBE_HOLD_RESULTS_WHEN_OFFLINE",
  "PROBE_SEND_RECENT_LOGS",
];

const ORIGINAL_ENVIRONMENT: Record<string, string | undefined> =
  Object.fromEntries(
    ENVIRONMENT_KEYS.map((key: string): [string, string | undefined] => {
      return [key, process.env[key]];
    }),
  );

function loadConfig(): {
  config: ConfigModule;
  warnings: Array<EnvironmentConfigWarning>;
} {
  let config: ConfigModule | undefined;
  let warnings: Array<EnvironmentConfigWarning> = [];

  jest.isolateModules(() => {
    /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
    const envParse: EnvParseModule =
      require("Common/Server/Utils/EnvParse") as EnvParseModule;

    envParse.ENVIRONMENT_CONFIG_WARNINGS.length = 0;
    config = require("../Config") as ConfigModule;
    warnings = [...envParse.ENVIRONMENT_CONFIG_WARNINGS];
    /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
  });

  if (!config) {
    throw new Error("Probe configuration did not load");
  }

  return { config, warnings };
}

beforeEach(() => {
  process.env["ONEUPTIME_URL"] = "http://oneuptime.test";
  process.env["PROBE_KEY"] = "test-probe-key";
  delete process.env["PROBE_HOLD_RESULTS_WHEN_OFFLINE"];
  delete process.env["PROBE_SEND_RECENT_LOGS"];
});

afterAll(() => {
  for (const key of ENVIRONMENT_KEYS) {
    const value: string | undefined = ORIGINAL_ENVIRONMENT[key];

    if (value === undefined) {
      delete process.env[key];
    } else {
      process.env[key] = value;
    }
  }
});

describe("PROBE_HOLD_RESULTS_WHEN_OFFLINE and PROBE_SEND_RECENT_LOGS", () => {
  test("default to true with no warnings when unset", () => {
    const { config, warnings } = loadConfig();

    expect(config.PROBE_HOLD_RESULTS_WHEN_OFFLINE).toBe(true);
    expect(config.PROBE_SEND_RECENT_LOGS).toBe(true);
    expect(warnings).toEqual([]);
  });

  test("default to true with no warnings when empty string (Docker Compose empty config.env)", () => {
    process.env["PROBE_HOLD_RESULTS_WHEN_OFFLINE"] = "";
    process.env["PROBE_SEND_RECENT_LOGS"] = "";

    const { config, warnings } = loadConfig();

    expect(config.PROBE_HOLD_RESULTS_WHEN_OFFLINE).toBe(true);
    expect(config.PROBE_SEND_RECENT_LOGS).toBe(true);
    expect(warnings).toEqual([]);
  });

  test.each([
    ["false", false],
    ["FALSE", false],
    [" false ", false],
    ["true", true],
    ["TRUE", true],
  ])("reads %p as %p with no warnings", (raw: string, expected: boolean) => {
    process.env["PROBE_HOLD_RESULTS_WHEN_OFFLINE"] = raw;
    process.env["PROBE_SEND_RECENT_LOGS"] = raw;

    const { config, warnings } = loadConfig();

    expect(config.PROBE_HOLD_RESULTS_WHEN_OFFLINE).toBe(expected);
    expect(config.PROBE_SEND_RECENT_LOGS).toBe(expected);
    expect(warnings).toEqual([]);
  });

  test("falls back to true and records a warning for an invalid value", () => {
    const warnSpy: SpyInstance<typeof console.warn> = jest
      .spyOn(console, "warn")
      .mockImplementation(() => {
        return undefined;
      });

    try {
      process.env["PROBE_HOLD_RESULTS_WHEN_OFFLINE"] = "no";
      process.env["PROBE_SEND_RECENT_LOGS"] = "off";

      const { config, warnings } = loadConfig();

      expect(config.PROBE_HOLD_RESULTS_WHEN_OFFLINE).toBe(true);
      expect(config.PROBE_SEND_RECENT_LOGS).toBe(true);
      expect(
        warnings.map((warning: EnvironmentConfigWarning): string => {
          return warning.envVar;
        }),
      ).toEqual(["PROBE_SEND_RECENT_LOGS", "PROBE_HOLD_RESULTS_WHEN_OFFLINE"]);
    } finally {
      warnSpy.mockRestore();
    }
  });
});
