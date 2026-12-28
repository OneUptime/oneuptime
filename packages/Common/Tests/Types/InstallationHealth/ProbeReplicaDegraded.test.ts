import { describe, expect, test } from "@jest/globals";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_SECONDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  INSTALLATION_HEALTH_CUSTOM_PROBE_FIX,
  INSTALLATION_HEALTH_HELM_PROBE_FIX,
} from "../../../Types/InstallationHealth/ProbeFixOnDeployment";
import {
  getProbeReplicaDegradedFindings,
  PROBE_REPLICA_DEGRADED_FIX,
  PROBE_REPLICA_DEGRADED_KINDS,
  PROBE_REPLICA_DEGRADED_WORDS,
  ProbeReplicaDegradedFinding,
} from "../../../Types/InstallationHealth/ProbeReplicaDegraded";
import { ProbeAutoscaler } from "../../../Types/Probe/ProbeDeployment";
import {
  evaluateProbeReplicaDiagnostics,
  ProbeFleetProbeDiagnostics,
  ProbeReplicaDiagnostics,
  ProbeReplicaIssueKind,
} from "../../../Types/Probe/ProbeReplicaDiagnostics";
import {
  fillTemplate,
  getTemplatePlaceholders,
} from "../../../Types/Translator";

/*
 * A PROBE'S COPIES IN TROUBLE, BY WHAT IS WRONG WITH THEM (#12791).
 *
 * The finding named the probe only, listed three causes, and told the
 * admin to inspect settings the Probes page did not show. Now each kind of
 * trouble is a finding of its own that names the copies it is on and the
 * one setting for that kind, as the copy is run.
 */

const NOW: string = "2026-12-04T10:00:00.000Z";

function replica(
  overrides: Partial<ProbeReplicaDiagnostics> = {},
): ProbeReplicaDiagnostics {
  return {
    instanceId: "probe-one-7f9c",
    hostname: "probe-one-7f9c",
    reportedVersion: "18.4.0",
    reportedAt: NOW,
    uptimeSeconds: 3600,
    monitoringWorkers: 5,
    monitorFetchLimit: 50,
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

// The probe as OneUptime reads it: its copies, evaluated as they are.
function probeOf(
  replicas: Array<ProbeReplicaDiagnostics>,
): ProbeFleetProbeDiagnostics {
  return {
    probeId: "p-1",
    probeName: "US-East",
    replicas: replicas,
    evaluation: evaluateProbeReplicaDiagnostics(replicas),
  };
}

function findingsOf(
  replicas: Array<ProbeReplicaDiagnostics>,
): Array<ProbeReplicaDegradedFinding> {
  return getProbeReplicaDegradedFindings({
    probe: probeOf(replicas),
    secondsWords: INSTALLATION_HEALTH_SECONDS,
  });
}

function onlyOf(
  replicas: Array<ProbeReplicaDiagnostics>,
): ProbeReplicaDegradedFinding {
  const findings: Array<ProbeReplicaDegradedFinding> = findingsOf(replicas);

  expect(findings).toHaveLength(1);

  return findings[0]!;
}

const COMPOSE: Partial<ProbeReplicaDiagnostics> = {
  configEnvPrefix: "GLOBAL_PROBE_2",
};

const HELM: Partial<ProbeReplicaDiagnostics> = {
  helmDeployment: {
    valuesPath: "probes.one",
    autoscaler: ProbeAutoscaler.None,
    maxReplicas: null,
  },
};

const DROPPED: Partial<ProbeReplicaDiagnostics> = {
  monitorBatcherDroppedCount: 12,
  deviceBatcherDroppedCount: 2,
};
const SYNTHETIC_WAITING: Partial<ProbeReplicaDiagnostics> = {
  syntheticSlotsUsed: 4,
  syntheticSlotsTotal: 4,
  syntheticWaiterCount: 6,
};
const DEVICE_POLLS_WAITING: Partial<ProbeReplicaDiagnostics> = {
  devicePollSlotsUsed: 25,
  devicePollSaturated: true,
};
const STALLS: Partial<ProbeReplicaDiagnostics> = {
  eventLoopMaxDriftMs: 3400,
};

describe("one finding for each kind of trouble a probe's copies have", () => {
  test("a healthy probe has none", () => {
    expect(findingsOf([replica()])).toEqual([]);
  });

  test("each kind is a finding of its own, worst first, each with its words", () => {
    const findings: Array<ProbeReplicaDegradedFinding> = findingsOf([
      replica({
        ...DROPPED,
        ...SYNTHETIC_WAITING,
        ...DEVICE_POLLS_WAITING,
        ...STALLS,
      }),
    ]);

    expect(
      findings.map((finding: ProbeReplicaDegradedFinding): string => {
        return finding.idPart;
      }),
    ).toEqual([
      "dropped-results",
      "synthetic-checks",
      "device-polls",
      "stalls",
    ]);
    expect(
      findings.map(
        (finding: ProbeReplicaDegradedFinding): ProbeReplicaIssueKind => {
          return finding.kind;
        },
      ),
    ).toEqual([...PROBE_REPLICA_DEGRADED_KINDS]);

    for (const finding of findings) {
      expect(finding.words).toBe(PROBE_REPLICA_DEGRADED_WORDS[finding.kind]);
    }
  });

  test("names the copies it is on, by hostname, and not the healthy ones", () => {
    const finding: ProbeReplicaDegradedFinding = onlyOf([
      replica({ instanceId: "a", hostname: "probe-one-aaaa", ...STALLS }),
      replica({ instanceId: "b", hostname: "probe-one-bbbb" }),
      replica({ instanceId: "c", hostname: "probe-one-cccc", ...STALLS }),
    ]);

    expect(finding.values["replicas"]).toBe("probe-one-aaaa, probe-one-cccc");
  });

  test("names five copies at most: the Global Probes page lists them all", () => {
    const replicas: Array<ProbeReplicaDiagnostics> = [];

    for (let index: number = 1; index <= 7; index++) {
      replicas.push(
        replica({
          instanceId: `r-${index}`,
          hostname: `probe-one-${index}`,
          ...STALLS,
        }),
      );
    }

    expect(onlyOf(replicas).values["replicas"]).toBe(
      "probe-one-1, probe-one-2, probe-one-3, probe-one-4, probe-one-5, …",
    );
  });

  test("says how many results its copies dropped, and how long they stalled", () => {
    expect(
      onlyOf([
        replica({ instanceId: "a", ...DROPPED }),
        replica({ instanceId: "b", monitorBatcherDroppedCount: 6 }),
      ]).plurals["results"]?.count,
    ).toBe(20);
    expect(
      onlyOf([
        replica({ instanceId: "a", eventLoopMaxDriftMs: 2100 }),
        replica({ instanceId: "b", eventLoopMaxDriftMs: 5600 }),
      ]).plurals["stall"],
    ).toEqual({ count: 6, ...INSTALLATION_HEALTH_SECONDS });
  });

  test("every value its words and fix ask for is there", () => {
    const deployments: Array<Partial<ProbeReplicaDiagnostics>> = [
      {},
      COMPOSE,
      HELM,
      { ...HELM, syntheticSlotsTotal: 2 },
    ];

    for (const deployment of deployments) {
      for (const finding of findingsOf([
        replica({
          ...deployment,
          ...DROPPED,
          ...SYNTHETIC_WAITING,
          ...DEVICE_POLLS_WAITING,
          ...STALLS,
        }),
      ])) {
        const values: Record<string, string> = {
          probe: "US-East",
          ...finding.values,
          ...Object.fromEntries(
            Object.keys(finding.plurals).map(
              (key: string): [string, string] => {
                return [key, "1"];
              },
            ),
          ),
        };

        for (const placeholder of [
          ...getTemplatePlaceholders(finding.words),
          ...getTemplatePlaceholders(finding.fix),
        ]) {
          expect({
            kind: finding.kind,
            placeholder,
            has: placeholder in values,
          }).toEqual({ kind: finding.kind, placeholder, has: true });
        }

        expect(fillTemplate(finding.fix, values)).not.toContain("{{");
      }
    }
  });
});

describe("each fix names the one setting for its kind, as the copy is run", () => {
  test("dropped results: OneUptime did not take them, which no setting of the probe's gives back", () => {
    for (const deployment of [{}, COMPOSE, HELM]) {
      const finding: ProbeReplicaDegradedFinding = onlyOf([
        replica({ ...deployment, ...DROPPED }),
      ]);

      expect(finding.fix).toBe(PROBE_REPLICA_DEGRADED_FIX.droppedResults);
      expect(finding.fix).toContain("the probe's log says which");
      expect(finding.fix).toContain("the count runs from when it started");
    }
  });

  test("synthetic checks waiting: how many it runs at once, or the Helm probe's memory limit while that holds it to fewer", () => {
    expect(
      onlyOf([replica({ ...COMPOSE, ...SYNTHETIC_WAITING })]),
    ).toMatchObject({
      fix: PROBE_REPLICA_DEGRADED_FIX.composeSyntheticChecks,
      values: { setting: "GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_CONCURRENCY" },
    });
    expect(onlyOf([replica({ ...HELM, ...SYNTHETIC_WAITING })])).toMatchObject({
      fix: PROBE_REPLICA_DEGRADED_FIX.helmSyntheticChecks,
      values: { setting: "probes.one.syntheticMonitorMaxConcurrency" },
    });
    // Fitted to its memory limit: two at once, where nothing holds it to four.
    expect(
      onlyOf([
        replica({
          ...HELM,
          syntheticSlotsUsed: 2,
          syntheticSlotsTotal: 2,
          syntheticWaiterCount: 3,
        }),
      ]),
    ).toMatchObject({
      fix: PROBE_REPLICA_DEGRADED_FIX.helmSyntheticChecksMemory,
      values: { setting: "probes.one.browserRunner.resources.limits.memory" },
    });
    expect(onlyOf([replica(SYNTHETIC_WAITING)]).fix).toBe(
      PROBE_REPLICA_DEGRADED_FIX.customSyntheticChecks,
    );
  });

  test("network device polls waiting: how many it polls at once", () => {
    expect(
      onlyOf([replica({ ...COMPOSE, ...DEVICE_POLLS_WAITING })]),
    ).toMatchObject({
      fix: PROBE_REPLICA_DEGRADED_FIX.composeDevicePolls,
      values: { setting: "GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY" },
    });
    expect(
      onlyOf([replica({ ...HELM, ...DEVICE_POLLS_WAITING })]),
    ).toMatchObject({
      fix: INSTALLATION_HEALTH_HELM_PROBE_FIX.devicePolls,
      values: { setting: "probes.one.networkDevicePollConcurrency" },
    });
    expect(onlyOf([replica(DEVICE_POLLS_WAITING)]).fix).toBe(
      INSTALLATION_HEALTH_CUSTOM_PROBE_FIX.devicePolls,
    );
  });

  test("stalls: CPU, or on Docker Compose, whose probes have no CPU setting, fewer checks at once", () => {
    expect(onlyOf([replica({ ...COMPOSE, ...STALLS })])).toMatchObject({
      fix: PROBE_REPLICA_DEGRADED_FIX.composeStalls,
      values: { setting: "GLOBAL_PROBE_2_MONITORING_WORKERS" },
    });
    expect(onlyOf([replica({ ...HELM, ...STALLS })])).toMatchObject({
      fix: PROBE_REPLICA_DEGRADED_FIX.helmStalls,
      values: { setting: "probes.one.resources.requests.cpu" },
    });
    expect(onlyOf([replica(STALLS)]).fix).toBe(
      PROBE_REPLICA_DEGRADED_FIX.customStalls,
    );
  });

  test("a fix never names another probe's settings", () => {
    for (const finding of findingsOf([
      replica({
        ...COMPOSE,
        ...SYNTHETIC_WAITING,
        ...DEVICE_POLLS_WAITING,
        ...STALLS,
      }),
    ])) {
      expect(JSON.stringify(finding.values)).not.toContain("GLOBAL_PROBE_1");
    }
  });
});

describe("on OneUptime Health", () => {
  const facts: (
    replicas: Array<ProbeReplicaDiagnostics>,
  ) => InstallationHealthFacts = (
    replicas: Array<ProbeReplicaDiagnostics>,
  ): InstallationHealthFacts => {
    const probe: ProbeFleetProbeDiagnostics = probeOf(replicas);

    return {
      isPostgresConnected: true,
      isClickhouseConnected: true,
      isValkeyConnected: true,
      probeFleetDiagnostics: {
        probes: [probe],
        totalReplicaCount: probe.evaluation.replicaCount,
        unhealthyReplicaCount: probe.evaluation.unhealthyReplicaCount,
        issueCountsByKind: probe.evaluation.issueCountsByKind,
      },
    } as InstallationHealthFacts;
  };

  test("each finding names the probe, its copies and the setting, and links the Global Probes page", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.probeFleetFindings(
        facts([replica({ ...COMPOSE, ...DROPPED, ...STALLS })]),
      );

    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual([
      "probe-replica-degraded-dropped-results-p-1",
      "probe-replica-degraded-stalls-p-1",
    ]);

    for (const finding of findings) {
      expect(finding.level).toBe(InstallationHealthLevel.Warn);
      expect(finding.title).toBe("Probe replica health");
      expect(finding.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.probes);
      // Its kind's guide: a finding that is one of many of its kind.
      expect(finding.guidePath).toBe(
        InstallationHealthUtil.getGuide(
          InstallationHealthFindingId.ProbeReplicaDegraded,
          undefined,
        ),
      );
    }

    expect(findings[0]!.sentence).toBe(
      "Probe US-East dropped 14 check results it could not hand to OneUptime, on probe-one-7f9c: their monitors missed those checks.",
    );
    expect(findings[1]!.sentence).toBe(
      "Probe US-East stalled for up to 3 seconds at a time, on probe-one-7f9c: it is short of CPU, so its checks can time out and their monitors seem down.",
    );
    expect(findings[1]!.fixSentence).toBe(
      "Give the server more CPU, or have the probe run fewer checks at once: lower GLOBAL_PROBE_2_MONITORING_WORKERS in config.env, then run npm start.",
    );
    // The count goes over the wire as a count, for the reader's plural.
    expect(findings[0]!.plurals?.["results"]?.count).toBe(14);
  });
});
