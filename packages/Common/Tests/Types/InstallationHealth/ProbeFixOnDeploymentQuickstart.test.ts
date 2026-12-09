import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  getDevicePollFixOnDeployment,
  getInvertedBatchingFixOnDeployment,
  getProbeFixOnDeployment,
  INSTALLATION_HEALTH_COMPOSE_PROBE_MORE_FIX,
  INSTALLATION_HEALTH_CUSTOM_PROBE_FIX,
  INSTALLATION_HEALTH_HELM_PROBE_FIX,
  INSTALLATION_HEALTH_QUICKSTART_PROBE_MORE_FIX,
  isQuickstartProbeSetting,
  ProbeFixWords,
  ProbeHelmDeploymentRunning,
} from "../../../Types/InstallationHealth/ProbeFixOnDeployment";
import { ProbeBehindWork } from "../../../Types/Probe/ProbeBehind";
import { ProbeAutoscaler } from "../../../Types/Probe/ProbeDeployment";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import {
  fillTemplate,
  getTemplatePlaceholders,
} from "../../../Types/Translator";

/*
 * A GLOBAL PROBE'S ADVICE, IN THE STANDALONE QUICKSTART'S OWN WORDS
 * (#13059).
 *
 * The quickstart (compose.quickstart.yml) runs one global probe, probe-1,
 * set by GLOBAL_PROBE_1_* in the .env beside compose.quickstart.yml, which
 * docker compose -f compose.quickstart.yml up -d applies; more copies of it
 * run elsewhere as custom probes. It has no config.env, no Helm chart and
 * no probe-2: any other probe reads there as one run by hand. Docker
 * Compose, Kubernetes and a server that cannot tell read what they read
 * before.
 */

const QUICKSTART: ServerInstallKind = ServerInstallKind.DockerComposeQuickstart;

/*
 * What the quickstart has none of: config.env, npm, the full install's
 * compose files, profiles and diagnose.sh, Helm and kubectl, a bare docker
 * compose that does not name its file, and a Helm value's camelCase or
 * dotted path.
 */
const NOT_THE_QUICKSTARTS: RegExp =
  /config\.env|\bnpm\b|docker-compose\.|diagnose\.sh|COMPOSE_PROFILES|COMPOSE_FILE|--profile|\bHelm\b|\bhelm\b|kubectl|values\.yaml|docker compose (?!-f compose\.quickstart\.yml)|\b[a-z]+[A-Z][A-Za-z]*\b|\b[a-z]+\.(?!env\b|yml\b|json\b|tar\b|dump\b|quickstart\b|seccomp\b)[a-z][A-Za-z]*/;

// A setting's name, as config.env and the quickstart's .env write it.
const SETTING_NAME: RegExp = /\b[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)+\b/g;

// The variable a custom probe reads itself, where it runs: not one of the quickstart's .env.
const CUSTOM_PROBE_VARIABLES: ReadonlyArray<string> = [
  "PROBE_NETWORK_DEVICE_POLL_CONCURRENCY",
  "PROBE_MONITORING_WORKERS",
];

// <repo>/packages/Common/Tests/Types/InstallationHealth -> <repo>
const COMPOSE_QUICKSTART: string = fs.readFileSync(
  path.join(
    path.resolve(__dirname, "../../../../.."),
    "compose.quickstart.yml",
  ),
  "utf8",
);

// Whether compose.quickstart.yml reads a setting from its .env.
const isReadByTheQuickstart: (name: string) => boolean = (
  name: string,
): boolean => {
  return (
    COMPOSE_QUICKSTART.includes(`\${${name}:`) ||
    COMPOSE_QUICKSTART.includes(`\${${name}}`)
  );
};

// What the plurals fill in, as the finding writes them.
const PLURALS: Record<string, string> = {
  polls: "about 190 devices",
  due: "about 1,200 devices",
};

const filled: (words: ProbeFixWords | null) => string = (
  words: ProbeFixWords | null,
): string => {
  return fillTemplate(words?.fix || "", { ...PLURALS, ...words?.values });
};

const CHART: ProbeHelmDeploymentRunning = {
  valuesPath: "probes.one",
  autoscaler: ProbeAutoscaler.Keda,
  maxReplicas: 3,
  running: 3,
};

const PROBE_1_POLLS: string = "GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY";
const PROBE_2_POLLS: string = "GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY";

// Every way a probe may say it is run, and how many copies it may need.
const EVERY_PROBE: ReadonlyArray<{
  helm: ProbeHelmDeploymentRunning | null | undefined;
  setting: string | null;
}> = [
  { helm: null, setting: PROBE_1_POLLS },
  { helm: null, setting: PROBE_2_POLLS },
  { helm: CHART, setting: null },
  { helm: null, setting: null },
  { helm: undefined, setting: null },
];

const expectQuickstartClean: (context: unknown, fix: string) => void = (
  context: unknown,
  fix: string,
): void => {
  expect({
    context,
    named: NOT_THE_QUICKSTARTS.exec(fix)?.[0],
    unfilled: fix.includes("{{"),
  }).toEqual({ context, named: undefined, unfilled: false });

  for (const name of fix.match(SETTING_NAME) || []) {
    if (!CUSTOM_PROBE_VARIABLES.includes(name)) {
      expect({ context, name, read: isReadByTheQuickstart(name) }).toEqual({
        context,
        name,
        read: true,
      });
    }
  }
};

describe("a global probe's advice on the standalone quickstart (#13059)", () => {
  test("every sized fix, filled, names none of config.env, npm, Helm and kubectl, and only settings the quickstart reads", () => {
    for (const probe of EVERY_PROBE) {
      for (const copies of [1, 5]) {
        const words: ProbeFixWords | null = getDevicePollFixOnDeployment({
          ...probe,
          copies: copies,
          value: "25",
          installKind: QUICKSTART,
        });

        expectQuickstartClean({ ...probe, copies }, filled(words));
      }
    }
  });

  test("probe-1 that needs more copies: its own setting in the quickstart's .env, then more copies elsewhere as custom probes", () => {
    const words: ProbeFixWords | null = getDevicePollFixOnDeployment({
      helm: null,
      setting: PROBE_1_POLLS,
      copies: 5,
      value: "25",
      installKind: QUICKSTART,
    });

    expect(words?.fix).toBe(
      INSTALLATION_HEALTH_QUICKSTART_PROBE_MORE_FIX.devicePollsCopies,
    );
    expect(filled(words)).toBe(
      "It polls about 190 devices a minute, and needs to poll about 1,200 devices a minute to poll each as often as set, which takes more than one copy of it. To keep up, set GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY in .env beside compose.quickstart.yml to 25, then run docker compose -f compose.quickstart.yml up -d, and give it the CPU to match. Then run more copies of it on other hosts, 5 in all, as custom probes with its ID and key and PROBE_NETWORK_DEVICE_POLL_CONCURRENCY set to 25.",
    );
    // Its one copy keeps the fix as it was: its own setting's (InstallationHealth).
    expect(
      getDevicePollFixOnDeployment({
        helm: null,
        setting: PROBE_1_POLLS,
        copies: 1,
        value: "25",
        installKind: QUICKSTART,
      }),
    ).toBeNull();
  });

  test("any other probe - another's settings, the chart's, or neither - reads as one run by hand; one nobody heard from, as it was", () => {
    for (const probe of [
      { helm: null, setting: PROBE_2_POLLS },
      { helm: CHART, setting: null },
      { helm: null, setting: null },
    ]) {
      expect(
        getDevicePollFixOnDeployment({
          ...probe,
          copies: 5,
          value: "25",
          installKind: QUICKSTART,
        })?.fix,
      ).toBe(INSTALLATION_HEALTH_CUSTOM_PROBE_FIX.devicePollsCopies);
      expect(
        getDevicePollFixOnDeployment({
          ...probe,
          copies: 1,
          value: "25",
          installKind: QUICKSTART,
        })?.fix,
      ).toBe(INSTALLATION_HEALTH_CUSTOM_PROBE_FIX.devicePollsOneCopy);
    }

    expect(
      getDevicePollFixOnDeployment({
        helm: undefined,
        setting: null,
        copies: 5,
        value: "25",
        installKind: QUICKSTART,
      }),
    ).toBeNull();

    for (const work of Object.values(ProbeBehindWork)) {
      const chart: ProbeFixWords | null = getProbeFixOnDeployment({
        helm: CHART,
        work: work,
        installKind: QUICKSTART,
      });

      expect(chart).toEqual(
        getProbeFixOnDeployment({
          helm: null,
          work: work,
          installKind: QUICKSTART,
        }),
      );
      expectQuickstartClean({ work }, filled(chart));
      expect(
        getProbeFixOnDeployment({
          helm: undefined,
          work: work,
          installKind: QUICKSTART,
        }),
      ).toBeNull();
    }
  });

  test("inverted batching on probe-1 names its settings in the quickstart's .env; any other probe, the variables it reads", () => {
    const probe1: ProbeFixWords | null = getInvertedBatchingFixOnDeployment(
      { configEnvPrefix: "GLOBAL_PROBE_1" },
      QUICKSTART,
    );

    expect(filled(probe1)).toBe(
      "Raise GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT (for example 50) and lower GLOBAL_PROBE_1_MONITORING_WORKERS in .env beside compose.quickstart.yml to keep throughput with fewer database queries, then run docker compose -f compose.quickstart.yml up -d.",
    );
    expectQuickstartClean("probe-1", filled(probe1));

    for (const replica of [
      { configEnvPrefix: "GLOBAL_PROBE_2" },
      {
        helmDeployment: {
          valuesPath: "probes.one",
          autoscaler: ProbeAutoscaler.None,
          maxReplicas: null,
        },
      },
      {},
      null,
    ]) {
      expect(
        getInvertedBatchingFixOnDeployment(replica, QUICKSTART),
      ).toBeNull();
    }
  });

  test("each quickstart sentence has the placeholders of its Docker Compose sentence", () => {
    for (const key of Object.keys(
      INSTALLATION_HEALTH_QUICKSTART_PROBE_MORE_FIX,
    ) as Array<keyof typeof INSTALLATION_HEALTH_QUICKSTART_PROBE_MORE_FIX>) {
      expect(
        getTemplatePlaceholders(
          INSTALLATION_HEALTH_QUICKSTART_PROBE_MORE_FIX[key],
        ).sort(),
      ).toEqual(
        getTemplatePlaceholders(
          INSTALLATION_HEALTH_COMPOSE_PROBE_MORE_FIX[key],
        ).sort(),
      );
      expect(INSTALLATION_HEALTH_QUICKSTART_PROBE_MORE_FIX[key]).toContain(
        "docker compose -f compose.quickstart.yml up -d",
      );
    }
  });

  test("only probe-1's settings are the quickstart's", () => {
    expect(isQuickstartProbeSetting(PROBE_1_POLLS)).toBe(true);
    expect(isQuickstartProbeSetting("GLOBAL_PROBE_1_MONITORING_WORKERS")).toBe(
      true,
    );
    expect(isQuickstartProbeSetting(PROBE_2_POLLS)).toBe(false);
    expect(isQuickstartProbeSetting("GLOBAL_PROBE_10_MONITORING_WORKERS")).toBe(
      false,
    );
    expect(isQuickstartProbeSetting(null)).toBe(false);
    expect(isQuickstartProbeSetting(undefined)).toBe(false);
  });
});

describe("the other installs read what they read before", () => {
  test("Docker Compose's probes, the chart's and those run by hand keep their words", () => {
    for (const installKind of [
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Kubernetes,
      ServerInstallKind.Unknown,
      undefined,
    ]) {
      expect(
        getDevicePollFixOnDeployment({
          helm: null,
          setting: PROBE_1_POLLS,
          copies: 5,
          value: "25",
          installKind: installKind,
        })?.fix,
      ).toBe(INSTALLATION_HEALTH_COMPOSE_PROBE_MORE_FIX.devicePollsCopies);
      expect(
        getDevicePollFixOnDeployment({
          helm: null,
          setting: PROBE_2_POLLS,
          copies: 1,
          value: "25",
          installKind: installKind,
        }),
      ).toBeNull();
      expect(
        getDevicePollFixOnDeployment({
          helm: CHART,
          setting: null,
          copies: 5,
          value: "25",
          installKind: installKind,
        })?.fix,
      ).toBe(INSTALLATION_HEALTH_HELM_PROBE_FIX.devicePollsAutoscaledRaiseMax);
      expect(
        getProbeFixOnDeployment({
          helm: CHART,
          work: ProbeBehindWork.MonitorChecks,
          installKind: installKind,
        })?.fix,
      ).toBe(INSTALLATION_HEALTH_HELM_PROBE_FIX.monitorChecksAtMax);
      expect(
        getInvertedBatchingFixOnDeployment(
          { configEnvPrefix: "GLOBAL_PROBE_1" },
          installKind,
        )?.fix,
      ).toBe(INSTALLATION_HEALTH_COMPOSE_PROBE_MORE_FIX.invertedBatching);
      expect(
        getInvertedBatchingFixOnDeployment(
          {
            helmDeployment: {
              valuesPath: "probes.one",
              autoscaler: ProbeAutoscaler.None,
              maxReplicas: null,
            },
          },
          installKind,
        )?.fix,
      ).toBe(INSTALLATION_HEALTH_HELM_PROBE_FIX.invertedBatching);
    }
  });
});
