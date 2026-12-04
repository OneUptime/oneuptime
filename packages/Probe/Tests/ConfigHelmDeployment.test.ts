import { ProbeHelmDeployment } from "Common/Types/Probe/ProbeDeployment";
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
 * A PROBE THAT THE HELM CHART RUNS SAYS HOW (#12962).
 *
 * templates/probe.yaml hands each probe its values path, probes.<name>,
 * and which autoscaler runs its replicas - KEDA, the HPA or none - with its
 * maximum. The probe reports them on /alive, so OneUptime Health's advice
 * names this probe's own values, and the autoscaler's maximum rather than
 * replicaCount, which the chart ignores while one runs. A probe the chart
 * does not run reports nothing.
 */

type ConfigModule = { PROBE_HELM_DEPLOYMENT: ProbeHelmDeployment | null };
type CollectorModule = {
  collectProbeReplicaDiagnostics: (now?: Date) => ProbeReplicaDiagnostics;
};

const HELM_KEYS: Array<string> = [
  "PROBE_DEPLOYED_BY",
  "PROBE_HELM_VALUES_PATH",
  "PROBE_AUTOSCALER",
  "PROBE_AUTOSCALER_MAX_REPLICAS",
];

const ENVIRONMENT_KEYS: Array<string> = [
  "ONEUPTIME_URL",
  "PROBE_KEY",
  ...HELM_KEYS,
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

// As templates/probe.yaml sets them on probes.eu-west, with KEDA on.
function deployedByTheChart(): void {
  process.env["PROBE_DEPLOYED_BY"] = "helm";
  process.env["PROBE_HELM_VALUES_PATH"] = "probes.eu-west";
  process.env["PROBE_AUTOSCALER"] = "keda";
  process.env["PROBE_AUTOSCALER_MAX_REPLICAS"] = "8";
}

beforeEach(() => {
  process.env["ONEUPTIME_URL"] = "http://oneuptime.test";
  process.env["PROBE_KEY"] = "test-probe-key";
  for (const key of HELM_KEYS) {
    delete process.env[key];
  }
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

describe("PROBE_HELM_DEPLOYMENT", () => {
  test("is not set on a probe the Helm chart does not run", () => {
    expect(loadConfig().PROBE_HELM_DEPLOYMENT).toBeNull();
  });

  test("is read from what the chart sets", () => {
    deployedByTheChart();

    expect(loadConfig().PROBE_HELM_DEPLOYMENT).toEqual({
      valuesPath: "probes.eu-west",
      autoscaler: "keda",
      maxReplicas: 8,
    });
  });

  test("is not read when it does not say the chart runs it", () => {
    deployedByTheChart();
    delete process.env["PROBE_DEPLOYED_BY"];

    expect(loadConfig().PROBE_HELM_DEPLOYMENT).toBeNull();
  });
});

describe("the diagnostics the probe reports on /alive", () => {
  test("say how the chart runs it, and the server reads it back", () => {
    deployedByTheChart();

    const reported: ProbeReplicaDiagnostics = collect();

    expect(reported.helmDeployment).toEqual({
      valuesPath: "probes.eu-west",
      autoscaler: "keda",
      maxReplicas: 8,
    });
    expect(
      parseProbeReplicaDiagnostics(JSON.parse(JSON.stringify(reported)))
        ?.helmDeployment,
    ).toEqual(reported.helmDeployment);
  });

  test("leave it out on a probe the chart does not run", () => {
    expect(collect()).not.toHaveProperty("helmDeployment");
  });
});
