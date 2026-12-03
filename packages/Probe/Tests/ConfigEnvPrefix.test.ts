import {
  ProbeReplicaDiagnostics,
  parseProbeReplicaDiagnostics,
} from "Common/Types/Probe/ProbeReplicaDiagnostics";
import {
  afterAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A PROBE THAT DOCKER COMPOSE RUNS SAYS WHOSE SETTINGS IT IS SET BY
 * (follow-up to #12675, OneUptime issue #11880).
 *
 * docker-compose.base.yml runs two global probes, probe-1 and probe-2, each
 * set by its own settings in config.env, and hands each the prefix of its
 * own as PROBE_CONFIG_ENV_PREFIX. The probe reports it on /alive, so
 * OneUptime Health's fix for it names its own setting - probe-2's
 * GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY, not probe-1's. Nothing
 * but a GLOBAL_PROBE_n prefix is reported, and a probe without one - the
 * Helm chart's, one run by hand - reports nothing.
 */

type ConfigModule = { PROBE_CONFIG_ENV_PREFIX: string | null };
type CollectorModule = {
  collectProbeReplicaDiagnostics: (now?: Date) => ProbeReplicaDiagnostics;
};

const ENVIRONMENT_KEYS: Array<string> = [
  "ONEUPTIME_URL",
  "PROBE_KEY",
  "PROBE_CONFIG_ENV_PREFIX",
];

const ORIGINAL_ENVIRONMENT: Record<string, string | undefined> =
  Object.fromEntries(
    ENVIRONMENT_KEYS.map((key: string): [string, string | undefined] => {
      return [key, process.env[key]];
    }),
  );

function loadConfig(): ConfigModule {
  let config: ConfigModule | undefined;

  jest.isolateModules(() => {
    /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
    config = require("../Config") as ConfigModule;
    /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
  });

  if (!config) {
    throw new Error("Probe configuration did not load");
  }

  return config;
}

function collect(): ProbeReplicaDiagnostics {
  let collector: CollectorModule | undefined;

  jest.isolateModules(() => {
    /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
    collector =
      require("../Utils/ProbeReplicaDiagnosticsCollector") as CollectorModule;
    /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
  });

  if (!collector) {
    throw new Error("Probe diagnostics collector did not load");
  }

  return collector.collectProbeReplicaDiagnostics(
    new Date("2026-12-03T12:00:00.000Z"),
  );
}

beforeEach(() => {
  process.env["ONEUPTIME_URL"] = "http://oneuptime.test";
  process.env["PROBE_KEY"] = "test-probe-key";
  delete process.env["PROBE_CONFIG_ENV_PREFIX"];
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

describe("PROBE_CONFIG_ENV_PREFIX", () => {
  test("is not set on a probe Docker Compose does not run", () => {
    expect(loadConfig().PROBE_CONFIG_ENV_PREFIX).toBeNull();
  });

  test.each([
    ["probe-1", "GLOBAL_PROBE_1", "GLOBAL_PROBE_1"],
    ["probe-2", "GLOBAL_PROBE_2", "GLOBAL_PROBE_2"],
    ["a third probe of an override file", "GLOBAL_PROBE_3", "GLOBAL_PROBE_3"],
    ["with spaces around it", " GLOBAL_PROBE_2 ", "GLOBAL_PROBE_2"],
  ])(
    "is read for %s",
    (_what: string, configured: string, expected: string) => {
      process.env["PROBE_CONFIG_ENV_PREFIX"] = configured;

      expect(loadConfig().PROBE_CONFIG_ENV_PREFIX).toBe(expected);
    },
  );

  test.each([
    ["nothing", ""],
    ["a setting, not its prefix", "GLOBAL_PROBE_2_MONITORING_WORKERS"],
    ["lower case", "global_probe_2"],
    ["no number", "GLOBAL_PROBE_"],
    ["probe zero", "GLOBAL_PROBE_0"],
    ["another variable's prefix", "PROBE"],
    ["words", "set GLOBAL_PROBE_2 instead"],
  ])("is not read from %s", (_what: string, configured: string) => {
    process.env["PROBE_CONFIG_ENV_PREFIX"] = configured;

    expect(loadConfig().PROBE_CONFIG_ENV_PREFIX).toBeNull();
  });
});

describe("the diagnostics the probe reports on /alive", () => {
  test("say whose settings it is set by, and the server reads it back", () => {
    process.env["PROBE_CONFIG_ENV_PREFIX"] = "GLOBAL_PROBE_2";

    const reported: ProbeReplicaDiagnostics = collect();

    expect(reported.configEnvPrefix).toBe("GLOBAL_PROBE_2");
    expect(
      parseProbeReplicaDiagnostics(JSON.parse(JSON.stringify(reported)))
        ?.configEnvPrefix,
    ).toBe("GLOBAL_PROBE_2");
  });

  test("leave it out on a probe without one", () => {
    const reported: ProbeReplicaDiagnostics = collect();

    expect(reported).not.toHaveProperty("configEnvPrefix");
  });
});
