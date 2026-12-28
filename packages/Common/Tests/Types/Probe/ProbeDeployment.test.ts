import {
  PROBE_HELM_DEPLOYMENT_ENVIRONMENT,
  ProbeAutoscaler,
  ProbeHelmDeployment,
  readProbeHelmDeployment,
  readProbeHelmDeploymentFromEnvironment,
} from "../../../Types/Probe/ProbeDeployment";
import {
  ProbeReplicaDiagnostics,
  getProbeHelmDeployment,
  parseProbeReplicaDiagnostics,
} from "../../../Types/Probe/ProbeReplicaDiagnostics";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * HOW THE HELM CHART RUNS A PROBE, AS THE PROBE SAYS ON /ALIVE (#12962).
 *
 * templates/probe.yaml tells each probe its values path, probes.<name>,
 * and which autoscaler runs its replicas, with its maximum. Nothing but
 * those shapes is read, and OneUptime Health names the chart's values for
 * a probe only when every copy heard from lately says the same.
 */

const NOW: Date = new Date("2026-12-03T12:00:00.000Z");
const WITHIN_MS: number = 5 * 60 * 1000;

const KEDA: ProbeHelmDeployment = {
  valuesPath: "probes.one",
  autoscaler: ProbeAutoscaler.Keda,
  maxReplicas: 10,
};

function copy(
  instanceId: string,
  helmDeployment?: unknown,
  agoMs: number = 30 * 1000,
): ProbeReplicaDiagnostics {
  return parseProbeReplicaDiagnostics({
    instanceId: instanceId,
    hostname: instanceId,
    reportedAt: new Date(NOW.getTime() - agoMs).toISOString(),
    ...(helmDeployment !== undefined ? { helmDeployment } : {}),
  })!;
}

describe("what the chart tells a probe", () => {
  test("is read on the chart's probes", () => {
    expect(
      readProbeHelmDeploymentFromEnvironment({
        PROBE_DEPLOYED_BY: "helm",
        PROBE_HELM_VALUES_PATH: "probes.one",
        PROBE_AUTOSCALER: "keda",
        PROBE_AUTOSCALER_MAX_REPLICAS: "10",
      }),
    ).toEqual(KEDA);
    expect(
      readProbeHelmDeploymentFromEnvironment({
        PROBE_DEPLOYED_BY: "helm",
        PROBE_HELM_VALUES_PATH: "probes.eu-west",
        PROBE_AUTOSCALER: "none",
        // No maximum without an autoscaler.
        PROBE_AUTOSCALER_MAX_REPLICAS: "10",
      }),
    ).toEqual({
      valuesPath: "probes.eu-west",
      autoscaler: ProbeAutoscaler.None,
      maxReplicas: null,
    });
    // An autoscaler whose maximum is unset.
    expect(
      readProbeHelmDeploymentFromEnvironment({
        PROBE_DEPLOYED_BY: "helm",
        PROBE_HELM_VALUES_PATH: "probes.one",
        PROBE_AUTOSCALER: "hpa",
      }),
    ).toEqual({
      valuesPath: "probes.one",
      autoscaler: ProbeAutoscaler.Hpa,
      maxReplicas: null,
    });
  });

  test("is nothing on a probe the chart does not run, or told something else", () => {
    for (const env of [
      {},
      // Docker Compose's probes say whose config.env settings they are set by.
      { PROBE_CONFIG_ENV_PREFIX: "GLOBAL_PROBE_1" },
      { PROBE_DEPLOYED_BY: "docker", PROBE_HELM_VALUES_PATH: "probes.one" },
      {
        PROBE_DEPLOYED_BY: "helm",
        PROBE_HELM_VALUES_PATH: "probes.one; rm -rf /",
        PROBE_AUTOSCALER: "none",
      },
      {
        PROBE_DEPLOYED_BY: "helm",
        PROBE_HELM_VALUES_PATH: "app.replicaCount",
        PROBE_AUTOSCALER: "none",
      },
      {
        PROBE_DEPLOYED_BY: "helm",
        PROBE_HELM_VALUES_PATH: "probes.one",
        PROBE_AUTOSCALER: "vpa",
      },
    ]) {
      expect(readProbeHelmDeploymentFromEnvironment(env)).toBeNull();
    }

    for (const max of ["0", "-1", "1.5", "lots", "100000"]) {
      expect(
        readProbeHelmDeploymentFromEnvironment({
          PROBE_DEPLOYED_BY: "helm",
          PROBE_HELM_VALUES_PATH: "probes.one",
          PROBE_AUTOSCALER: "keda",
          PROBE_AUTOSCALER_MAX_REPLICAS: max,
        })?.maxReplicas,
      ).toBeNull();
    }
  });

  test("names the variables the chart sets on each probe", () => {
    const template: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../../HelmChart/Public/oneuptime/templates/probe.yaml",
      ),
      "utf8",
    );

    for (const name of Object.values(PROBE_HELM_DEPLOYMENT_ENVIRONMENT)) {
      expect(template).toContain(`- name: ${name}\n`);
    }
  });
});

describe("what the server reads back", () => {
  test("keeps what the chart would say, and nothing else", () => {
    expect(copy("a", KEDA).helmDeployment).toEqual(KEDA);
    expect(copy("a")).not.toHaveProperty("helmDeployment");
    expect(
      copy("a", { valuesPath: "../etc", autoscaler: "none" }),
    ).not.toHaveProperty("helmDeployment");
    expect(readProbeHelmDeployment("probes.one")).toBeNull();
  });

  test("is the chart's when every copy heard from lately says the same, with how many they are", () => {
    expect(
      getProbeHelmDeployment({
        replicas: [
          copy("a", KEDA),
          copy("b", KEDA),
          copy("c", undefined, WITHIN_MS * 2),
        ],
        now: NOW,
        withinMs: WITHIN_MS,
      }),
    ).toEqual({ helm: KEDA, running: 2 });
  });

  test("is not the chart's when a copy says none or another", () => {
    for (const other of [
      undefined,
      { ...KEDA, maxReplicas: 20 },
      { ...KEDA, valuesPath: "probes.two" },
    ]) {
      expect(
        getProbeHelmDeployment({
          replicas: [copy("a", KEDA), copy("b", other)],
          now: NOW,
          withinMs: WITHIN_MS,
        }),
      ).toEqual({ helm: null, running: 2 });
    }
  });

  test("cannot tell when no copy was heard from lately", () => {
    expect(
      getProbeHelmDeployment({
        replicas: [copy("a", KEDA, WITHIN_MS * 2)],
        now: NOW,
        withinMs: WITHIN_MS,
      }),
    ).toBeNull();
    expect(
      getProbeHelmDeployment({ replicas: [], now: NOW, withinMs: WITHIN_MS }),
    ).toBeNull();
  });
});
