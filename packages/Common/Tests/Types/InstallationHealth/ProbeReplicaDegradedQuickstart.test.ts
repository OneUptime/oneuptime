import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { INSTALLATION_HEALTH_CUSTOM_PROBE_FIX } from "../../../Types/InstallationHealth/ProbeFixOnDeployment";
import {
  getProbeReplicaDegradedFindings,
  PROBE_REPLICA_DEGRADED_FIX,
  ProbeReplicaDegradedFinding,
} from "../../../Types/InstallationHealth/ProbeReplicaDegraded";
import { ProbeAutoscaler } from "../../../Types/Probe/ProbeDeployment";
import {
  evaluateProbeReplicaDiagnostics,
  ProbeReplicaDiagnostics,
  ProbeReplicaIssueKind,
} from "../../../Types/Probe/ProbeReplicaDiagnostics";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import {
  fillTemplate,
  getTemplatePlaceholders,
} from "../../../Types/Translator";

/*
 * A PROBE'S COPIES IN TROUBLE, IN THE STANDALONE QUICKSTART'S OWN WORDS
 * (#13059).
 *
 * The quickstart (compose.quickstart.yml) runs one global probe, probe-1,
 * set by GLOBAL_PROBE_1_* in the .env beside compose.quickstart.yml, which
 * docker compose -f compose.quickstart.yml up -d applies. It has no
 * config.env, no npm start, no Helm chart and no probe-2: any other probe
 * reads there as one run by hand. Docker Compose, Kubernetes and a server
 * that cannot tell read what they read before.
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

const SECONDS: Readonly<{ one: string; other: string }> = {
  one: "{{count}} second",
  other: "{{count}} seconds",
};

function replica(
  overrides: Partial<ProbeReplicaDiagnostics> = {},
): ProbeReplicaDiagnostics {
  return {
    instanceId: "probe-1-7f9c",
    hostname: "7f9c2b1a3d4e",
    reportedVersion: "18.4.0",
    reportedAt: "2026-12-08T10:00:00.000Z",
    uptimeSeconds: 3600,
    monitoringWorkers: 5,
    monitorFetchLimit: 10,
    invertedBatching: false,
    monitorSlotsUsed: 1,
    monitorSlotsTotal: 50,
    syntheticSlotsUsed: 0,
    syntheticSlotsTotal: 4,
    syntheticWaiterCount: 0,
    syntheticRejectedCount: 0,
    devicePollSlotsUsed: 0,
    devicePollSlotsTotal: 25,
    devicePollSaturated: false,
    monitorBatcherQueueSize: 0,
    monitorBatcherDroppedCount: 0,
    deviceBatcherQueueSize: 0,
    deviceBatcherDroppedCount: 0,
    eventLoopMaxDriftMs: 20,
    rssBytes: 256 * 1024 * 1024,
    heapUsedBytes: 128 * 1024 * 1024,
    icmpCapable: true,
    icmpError: null,
    icmpFallbackActive: false,
    playwrightReady: true,
    playwrightError: null,
    devShmFreeBytes: 512 * 1024 * 1024,
    ...overrides,
  };
}

// A copy with every kind of trouble: dropped results, synthetic checks and device polls waiting, stalls.
const EVERY_TROUBLE: Partial<ProbeReplicaDiagnostics> = {
  monitorBatcherDroppedCount: 12,
  deviceBatcherDroppedCount: 2,
  syntheticSlotsUsed: 2,
  syntheticSlotsTotal: 2,
  syntheticWaiterCount: 6,
  devicePollSlotsUsed: 25,
  devicePollSaturated: true,
  eventLoopMaxDriftMs: 3400,
};

const PROBE_1: Partial<ProbeReplicaDiagnostics> = {
  configEnvPrefix: "GLOBAL_PROBE_1",
};

const HELM: Partial<ProbeReplicaDiagnostics> = {
  helmDeployment: {
    valuesPath: "probes.one",
    autoscaler: ProbeAutoscaler.None,
    maxReplicas: null,
  },
};

function findingsOn(
  overrides: Partial<ProbeReplicaDiagnostics>,
  installKind?: ServerInstallKind | undefined,
): Array<ProbeReplicaDegradedFinding> {
  const replicas: Array<ProbeReplicaDiagnostics> = [
    replica({ ...EVERY_TROUBLE, ...overrides }),
  ];

  return getProbeReplicaDegradedFindings({
    probe: {
      probeId: "p-1",
      probeName: "Probe-1",
      replicas: replicas,
      evaluation: evaluateProbeReplicaDiagnostics(replicas),
    },
    secondsWords: SECONDS,
    installKind: installKind,
  });
}

// Each finding's fix, filled, by its kind.
function fixesOn(
  overrides: Partial<ProbeReplicaDiagnostics>,
  installKind?: ServerInstallKind | undefined,
): Map<ProbeReplicaIssueKind, string> {
  return new Map<ProbeReplicaIssueKind, string>(
    findingsOn(overrides, installKind).map(
      (
        finding: ProbeReplicaDegradedFinding,
      ): [ProbeReplicaIssueKind, string] => {
        return [finding.kind, fillTemplate(finding.fix, finding.values)];
      },
    ),
  );
}

describe("a probe's copies in trouble, on the standalone quickstart (#13059)", () => {
  test("every fix, filled, names none of config.env, npm, Helm and kubectl, and leaves no placeholder: probe-1, another probe, the chart's, or one run by hand", () => {
    for (const overrides of [
      PROBE_1,
      { configEnvPrefix: "GLOBAL_PROBE_2" },
      HELM,
      {},
    ]) {
      const fixes: Map<ProbeReplicaIssueKind, string> = fixesOn(
        overrides,
        QUICKSTART,
      );

      expect(fixes.size).toBe(4);

      for (const [kind, fix] of fixes) {
        expect({
          overrides,
          kind,
          named: NOT_THE_QUICKSTARTS.exec(fix)?.[0],
          unfilled: fix.includes("{{"),
        }).toEqual({ overrides, kind, named: undefined, unfilled: false });
      }
    }
  });

  test("probe-1's fixes name its GLOBAL_PROBE_1_* settings in the quickstart's .env, and docker compose -f compose.quickstart.yml up -d", () => {
    const fixes: Map<ProbeReplicaIssueKind, string> = fixesOn(
      PROBE_1,
      QUICKSTART,
    );

    expect(fixes.get(ProbeReplicaIssueKind.SyntheticSaturated)).toBe(
      "Let it run more synthetic checks at once: raise GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY in .env beside compose.quickstart.yml, and GLOBAL_PROBE_1_MEMORY_LIMIT with it if .env sets one, then run docker compose -f compose.quickstart.yml up -d. Each check takes up to 1.5 GiB of memory, so give the server the memory for them.",
    );
    expect(fixes.get(ProbeReplicaIssueKind.DevicePollSaturated)).toBe(
      "Let the probe poll more devices at once, and give it the CPU to match: raise GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d.",
    );
    expect(fixes.get(ProbeReplicaIssueKind.HighEventLoopDrift)).toBe(
      "Give the server more CPU, or have the probe run fewer checks at once: lower GLOBAL_PROBE_1_MONITORING_WORKERS in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d.",
    );
    // No setting gives dropped results back: the same words on every install.
    expect(fixes.get(ProbeReplicaIssueKind.BatcherDrops)).toBe(
      PROBE_REPLICA_DEGRADED_FIX.droppedResults,
    );

    for (const fix of fixes.values()) {
      for (const name of fix.match(SETTING_NAME) || []) {
        expect({ name, read: isReadByTheQuickstart(name) }).toEqual({
          name,
          read: true,
        });
      }
    }
  });

  test("any other probe - another's settings, the chart's, or neither - reads as one run by hand", () => {
    for (const overrides of [{ configEnvPrefix: "GLOBAL_PROBE_2" }, HELM, {}]) {
      const fixes: Map<ProbeReplicaIssueKind, string> = fixesOn(
        overrides,
        QUICKSTART,
      );

      expect(fixes.get(ProbeReplicaIssueKind.SyntheticSaturated)).toBe(
        PROBE_REPLICA_DEGRADED_FIX.customSyntheticChecks,
      );
      expect(fixes.get(ProbeReplicaIssueKind.DevicePollSaturated)).toBe(
        INSTALLATION_HEALTH_CUSTOM_PROBE_FIX.devicePolls,
      );
      expect(fixes.get(ProbeReplicaIssueKind.HighEventLoopDrift)).toBe(
        PROBE_REPLICA_DEGRADED_FIX.customStalls,
      );
    }
  });

  test("each quickstart sentence has the placeholders of its Docker Compose sentence", () => {
    const pairs: Array<[string, string]> = [
      [
        PROBE_REPLICA_DEGRADED_FIX.quickstartSyntheticChecks,
        PROBE_REPLICA_DEGRADED_FIX.composeSyntheticChecks,
      ],
      [
        PROBE_REPLICA_DEGRADED_FIX.quickstartDevicePolls,
        PROBE_REPLICA_DEGRADED_FIX.composeDevicePolls,
      ],
      [
        PROBE_REPLICA_DEGRADED_FIX.quickstartStalls,
        PROBE_REPLICA_DEGRADED_FIX.composeStalls,
      ],
    ];

    for (const [quickstart, sibling] of pairs) {
      expect(getTemplatePlaceholders(quickstart).sort()).toEqual(
        getTemplatePlaceholders(sibling).sort(),
      );
      expect(quickstart).toContain(
        "docker compose -f compose.quickstart.yml up -d",
      );
    }
  });
});

describe("the other installs read what they read before", () => {
  test("Docker Compose's probes, the chart's and those run by hand keep their words on every other install", () => {
    for (const installKind of [
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Kubernetes,
      ServerInstallKind.Unknown,
      undefined,
    ]) {
      expect(
        fixesOn(PROBE_1, installKind).get(
          ProbeReplicaIssueKind.DevicePollSaturated,
        ),
      ).toBe(
        "Let the probe poll more devices at once, and give it the CPU to match: raise GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY in config.env, then run npm start.",
      );

      const compose: Array<ProbeReplicaDegradedFinding> = findingsOn(
        { configEnvPrefix: "GLOBAL_PROBE_2" },
        installKind,
      );
      const helm: Array<ProbeReplicaDegradedFinding> = findingsOn(
        HELM,
        installKind,
      );
      const byHand: Array<ProbeReplicaDegradedFinding> = findingsOn(
        {},
        installKind,
      );
      const fixOf: (
        findings: Array<ProbeReplicaDegradedFinding>,
        kind: ProbeReplicaIssueKind,
      ) => string | undefined = (
        findings: Array<ProbeReplicaDegradedFinding>,
        kind: ProbeReplicaIssueKind,
      ): string | undefined => {
        return findings.find(
          (finding: ProbeReplicaDegradedFinding): boolean => {
            return finding.kind === kind;
          },
        )?.fix;
      };

      expect(fixOf(compose, ProbeReplicaIssueKind.HighEventLoopDrift)).toBe(
        PROBE_REPLICA_DEGRADED_FIX.composeStalls,
      );
      expect(fixOf(compose, ProbeReplicaIssueKind.SyntheticSaturated)).toBe(
        PROBE_REPLICA_DEGRADED_FIX.composeSyntheticChecks,
      );
      expect(fixOf(helm, ProbeReplicaIssueKind.HighEventLoopDrift)).toBe(
        PROBE_REPLICA_DEGRADED_FIX.helmStalls,
      );
      expect(fixOf(helm, ProbeReplicaIssueKind.SyntheticSaturated)).toBe(
        PROBE_REPLICA_DEGRADED_FIX.helmSyntheticChecksMemory,
      );
      expect(fixOf(byHand, ProbeReplicaIssueKind.HighEventLoopDrift)).toBe(
        PROBE_REPLICA_DEGRADED_FIX.customStalls,
      );
    }
  });
});
