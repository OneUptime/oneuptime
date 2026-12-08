import InstallationHealthUtil, {
  INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthProbeBehind,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  INSTALLATION_HEALTH_COMPOSE_PROBE_MORE_FIX,
  INSTALLATION_HEALTH_CUSTOM_PROBE_FIX,
  INSTALLATION_HEALTH_HELM_PROBE_FIX,
  INSTALLATION_HEALTH_QUICKSTART_PROBE_MORE_FIX,
  ProbeHelmDeploymentRunning,
} from "../../../Types/InstallationHealth/ProbeFixOnDeployment";
import { ProbeBehindWork } from "../../../Types/Probe/ProbeBehind";
import ProbeDevicePollCapacityUtil, {
  MAX_POLLS_AT_ONCE_PER_COPY,
  ProbeDevicePollCapacity,
} from "../../../Types/Probe/ProbeDevicePollCapacity";
import { ProbeAutoscaler } from "../../../Types/Probe/ProbeDeployment";
import {
  ProbeFleetDiagnosticsSummary,
  ProbeReplicaDiagnostics,
  ProbeReplicaIssueKind,
  parseProbeReplicaDiagnostics,
} from "../../../Types/Probe/ProbeReplicaDiagnostics";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * A GLOBAL PROBE'S ADVICE NAMES THE SETTING OF HOW IT IS RUN (#12962).
 *
 * OneUptime Health told every probe that needs more copies to set the Helm
 * chart's replicaCount: Docker Compose runs one copy of each probe, and the
 * chart ignores replicaCount while KEDA or the HPA runs the replicas. The
 * chart's probes now say where their values are and which autoscaler runs
 * them; Compose's say whose config.env settings they are set by; a probe
 * run by hand says neither. So:
 *
 *   - a Helm probe with KEDA that needs more copies is told its
 *     keda.minReplicas, and keda.maxReplicas while that is fewer - never
 *     replicaCount;
 *   - a Compose probe that needs more copies is never told a Helm value;
 *   - inverted batching on Compose's probe-2 names GLOBAL_PROBE_2_'s
 *     settings, on the chart's probes their values;
 *   - a probe run by hand is told the PROBE_* variables it reads.
 */

const ADMIN_LOCALES: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

// Behind on its devices by six times: five copies of 25 at once each.
const FIVE_COPIES: ProbeDevicePollCapacity = ProbeDevicePollCapacityUtil.assess(
  {
    deviceCount: 6000,
    pollsDuePerMinute: 1200,
    pollsPerMinute: 6000 / 31,
    copies: [1, 2, 3, 4, 5].map(() => {
      return { pollsAtOnce: 25, isSaturated: true };
    }),
  },
);

const ONE_COPY: ProbeDevicePollCapacity = ProbeDevicePollCapacityUtil.assess({
  deviceCount: 400,
  pollsDuePerMinute: 80,
  pollsPerMinute: 30,
  copies: [{ pollsAtOnce: 25, isSaturated: true }],
});

const COPIES: string = String(FIVE_COPIES.suggestedCopies);
const EACH: string = String(FIVE_COPIES.suggestedPollsAtOnceEach);

function helm(
  overrides: Partial<ProbeHelmDeploymentRunning> = {},
): ProbeHelmDeploymentRunning {
  return {
    valuesPath: "probes.one",
    autoscaler: ProbeAutoscaler.None,
    maxReplicas: null,
    running: 1,
    ...overrides,
  };
}

function facts(
  overrides: Partial<InstallationHealthFacts>,
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    version: {
      current: "18.4.0",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    ...overrides,
  };
}

function behind(
  probe: Partial<InstallationHealthProbeBehind>,
  installKind?: ServerInstallKind,
): InstallationHealthFinding {
  const findings: Array<InstallationHealthFinding> =
    InstallationHealthUtil.probeFindings(
      facts({
        installKind: installKind,
        globalProbesBehind: [
          {
            id: "11111111-1111-4111-8111-111111111111",
            name: "Probe-1",
            since: "2026-12-03T11:20:00.000Z",
            work: ProbeBehindWork.DevicePolls,
            behindByMs: 26 * 60 * 1000,
            ...probe,
          },
        ],
      }),
    );

  expect(findings).toHaveLength(1);
  return findings[0]!;
}

describe("a probe the Helm chart runs, behind on its network devices", () => {
  test("with KEDA, needing more copies than it runs: its minimum, which its maximum allows, never replicaCount", () => {
    const finding: InstallationHealthFinding = behind({
      capacity: FIVE_COPIES,
      helm: helm({
        autoscaler: ProbeAutoscaler.Keda,
        maxReplicas: 100,
        running: 1,
      }),
    });

    expect(finding.fix).toBe(
      INSTALLATION_HEALTH_HELM_PROBE_FIX.devicePollsAutoscaled,
    );
    expect(finding.fixSentence).toContain(
      `set probes.one.keda.minReplicas to ${COPIES}, which its autoscaler's maximum of 100 allows, and probes.one.networkDevicePollConcurrency to ${EACH} in the Helm values`,
    );
    expect(finding.fixSentence).not.toContain("replicaCount");
  });

  test("with KEDA at a maximum below what it needs: raise keda.maxReplicas", () => {
    const finding: InstallationHealthFinding = behind({
      capacity: FIVE_COPIES,
      helm: helm({
        autoscaler: ProbeAutoscaler.Keda,
        maxReplicas: 2,
        running: 2,
      }),
    });

    expect(finding.fix).toBe(
      INSTALLATION_HEALTH_HELM_PROBE_FIX.devicePollsAutoscaledRaiseMax,
    );
    expect(finding.fixSentence).toContain(
      `set probes.one.keda.maxReplicas and probes.one.keda.minReplicas to ${COPIES}`,
    );
    expect(finding.fixSentence).not.toContain("replicaCount");
  });

  test("with the HPA, its own minimum and maximum", () => {
    for (const maxReplicas of [2, null]) {
      const finding: InstallationHealthFinding = behind({
        capacity: FIVE_COPIES,
        helm: helm({ autoscaler: ProbeAutoscaler.Hpa, maxReplicas }),
      });

      expect(finding.fixSentence).toContain(
        "probes.one.autoscaling.maxReplicas and probes.one.autoscaling.minReplicas",
      );
      expect(finding.fixSentence).not.toContain("replicaCount");
    }
  });

  test("with no autoscaler: its own replicaCount and concurrency", () => {
    const finding: InstallationHealthFinding = behind({
      capacity: FIVE_COPIES,
      helm: helm({ valuesPath: "probes.eu-west" }),
    });

    expect(finding.fix).toBe(
      INSTALLATION_HEALTH_HELM_PROBE_FIX.devicePollsCopies,
    );
    expect(finding.fixSentence).toContain(
      `set probes.eu-west.replicaCount to ${COPIES} and probes.eu-west.networkDevicePollConcurrency to ${EACH} in the Helm values`,
    );
  });

  test("on one copy: its own concurrency in the Helm values, and nothing of Docker Compose", () => {
    const finding: InstallationHealthFinding = behind({
      capacity: ONE_COPY,
      helm: helm({ autoscaler: ProbeAutoscaler.Keda, maxReplicas: 10 }),
    });

    expect(finding.fix).toBe(
      INSTALLATION_HEALTH_HELM_PROBE_FIX.devicePollsOneCopy,
    );
    expect(finding.fixSentence).toContain(
      `set probes.one.networkDevicePollConcurrency in the Helm values to ${ONE_COPY.suggestedPollsAtOnceEach}`,
    );
    expect(finding.fixSentence).not.toMatch(/config\.env|GLOBAL_PROBE_/);
  });

  test("not sized: raise its own concurrency", () => {
    const finding: InstallationHealthFinding = behind({ helm: helm() });

    expect(finding.fixSentence).toBe(
      "Let the probe poll more devices at once, and give it the CPU to match: raise probes.one.networkDevicePollConcurrency in the Helm values.",
    );
  });
});

describe("a probe the Helm chart runs, behind on its monitors", () => {
  test("its own workers", () => {
    const finding: InstallationHealthFinding = behind({
      work: ProbeBehindWork.MonitorChecks,
      helm: helm({ valuesPath: "probes.eu-west" }),
    });

    expect(finding.fixSentence).toBe(
      "Give the probe more CPU and memory, or let it check more monitors at once: raise probes.eu-west.monitoringWorkers in the Helm values.",
    );
  });

  test("while its autoscaler runs as many replicas as it may: raise that maximum", () => {
    const finding: InstallationHealthFinding = behind({
      work: ProbeBehindWork.MonitorChecks,
      helm: helm({
        autoscaler: ProbeAutoscaler.Keda,
        maxReplicas: 4,
        running: 4,
      }),
    });

    expect(finding.fixSentence).toBe(
      "Its autoscaler already runs as many replicas as it may (4): raise probes.one.keda.maxReplicas in the Helm values, or let each check more monitors at once with probes.one.monitoringWorkers, and give them the CPU and memory to match.",
    );
  });

  test("below its maximum, the setting of each replica", () => {
    const finding: InstallationHealthFinding = behind({
      work: ProbeBehindWork.MonitorChecks,
      helm: helm({
        autoscaler: ProbeAutoscaler.Hpa,
        maxReplicas: 10,
        running: 3,
      }),
    });

    expect(finding.fix).toBe(INSTALLATION_HEALTH_HELM_PROBE_FIX.monitorChecks);
  });
});

describe("a probe Docker Compose runs", () => {
  test("needing more copies than its one: never a Helm value", () => {
    const finding: InstallationHealthFinding = behind(
      {
        capacity: FIVE_COPIES,
        configEnvPrefix: "GLOBAL_PROBE_1",
        helm: null,
      },
      ServerInstallKind.DockerCompose,
    );

    expect(finding.fix).toBe(
      INSTALLATION_HEALTH_COMPOSE_PROBE_MORE_FIX.devicePollsCopies,
    );
    expect(finding.fixSentence).toContain(
      `set GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY in config.env to ${EACH}`,
    );
    expect(finding.fixSentence).toContain(`${COPIES} in all`);
    expect(finding.fixSentence).not.toMatch(/Helm|replicaCount|probes\./);
    // It needs more than one copy because one may poll only so many at once.
    expect(Number(EACH)).toBeLessThanOrEqual(MAX_POLLS_AT_ONCE_PER_COPY);
  });
});

describe("a probe run by hand, or whose copies say different things", () => {
  test("is told the PROBE_* variables it reads", () => {
    expect(behind({ capacity: FIVE_COPIES, helm: null }).fixSentence).toContain(
      `run ${COPIES} copies of it, each with PROBE_NETWORK_DEVICE_POLL_CONCURRENCY set to ${EACH}`,
    );
    expect(behind({ capacity: ONE_COPY, helm: null }).fix).toBe(
      INSTALLATION_HEALTH_CUSTOM_PROBE_FIX.devicePollsOneCopy,
    );
    expect(behind({ helm: null }).fix).toBe(
      INSTALLATION_HEALTH_CUSTOM_PROBE_FIX.devicePolls,
    );
    expect(
      behind({ work: ProbeBehindWork.MonitorChecks, helm: null }).fix,
    ).toBe(INSTALLATION_HEALTH_CUSTOM_PROBE_FIX.monitorChecks);

    for (const finding of [
      behind({ capacity: FIVE_COPIES, helm: null }),
      behind({ helm: null }),
    ]) {
      expect(finding.fixSentence).not.toMatch(/Helm|replicaCount|config\.env/);
    }
  });
});

describe("a probe no copy of which was heard from", () => {
  test("keeps the fixes it had: this install's, and the sized ones of before", () => {
    const fixOn: Readonly<Partial<Record<ServerInstallKind, string>>> =
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.GlobalProbeDevicesBehind
      ].fixOn!;

    expect(behind({}, ServerInstallKind.Kubernetes).fix).toBe(
      fixOn[ServerInstallKind.Kubernetes],
    );
    expect(behind({ capacity: FIVE_COPIES }).fix).toBe(
      INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.copies,
    );
    expect(behind({ capacity: ONE_COPY }).fix).toBe(
      INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.oneCopy,
    );
  });
});

describe("inverted batching", () => {
  function batchingFinding(
    replica: Record<string, unknown>,
  ): InstallationHealthFinding {
    const parsed: ProbeReplicaDiagnostics = parseProbeReplicaDiagnostics({
      instanceId: "a",
      hostname: "a",
      reportedAt: "2026-12-03T12:00:00.000Z",
      monitoringWorkers: 50,
      monitorFetchLimit: 1,
      ...replica,
    })!;
    const fleet: ProbeFleetDiagnosticsSummary = {
      probes: [
        {
          probeId: "22222222-2222-4222-8222-222222222222",
          probeName: "Probe-2",
          replicas: [parsed],
          evaluation: {
            replicaCount: 1,
            healthyReplicaCount: 0,
            unhealthyReplicaCount: 1,
            issues: [],
            issueCountsByKind: { [ProbeReplicaIssueKind.InvertedBatching]: 1 },
          },
        },
      ],
      totalReplicaCount: 1,
      unhealthyReplicaCount: 1,
      issueCountsByKind: { [ProbeReplicaIssueKind.InvertedBatching]: 1 },
    };
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.probeFleetFindings(
        facts({ probeFleetDiagnostics: fleet }),
      ).filter((finding: InstallationHealthFinding): boolean => {
        return finding.id.startsWith(
          InstallationHealthFindingId.ProbeInvertedBatching,
        );
      });

    expect(findings).toHaveLength(1);
    return findings[0]!;
  }

  test("raised by Docker Compose's probe-2: GLOBAL_PROBE_2_'s settings", () => {
    expect(
      batchingFinding({ configEnvPrefix: "GLOBAL_PROBE_2" }).fixSentence,
    ).toBe(
      "Raise GLOBAL_PROBE_2_MONITOR_FETCH_LIMIT (for example 50) and lower GLOBAL_PROBE_2_MONITORING_WORKERS in config.env to keep throughput with fewer database queries.",
    );
  });

  test("raised by a probe the chart runs: its values", () => {
    expect(
      batchingFinding({
        helmDeployment: {
          valuesPath: "probes.eu-west",
          autoscaler: "none",
          maxReplicas: null,
        },
      }).fixSentence,
    ).toBe(
      "Raise probes.eu-west.monitorFetchLimit (for example 50) and lower probes.eu-west.monitoringWorkers in the Helm values to keep throughput with fewer database queries.",
    );
  });

  test("raised by a probe that says neither: the variables it reads", () => {
    expect(batchingFinding({}).fix).toBe(
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.ProbeInvertedBatching
      ].fix,
    );
  });
});

describe("every Admin Dashboard language", () => {
  const sentences: Array<string> = [
    ...Object.values(INSTALLATION_HEALTH_HELM_PROBE_FIX),
    ...Object.values(INSTALLATION_HEALTH_COMPOSE_PROBE_MORE_FIX),
    ...Object.values(INSTALLATION_HEALTH_QUICKSTART_PROBE_MORE_FIX),
    ...Object.values(INSTALLATION_HEALTH_CUSTOM_PROBE_FIX),
  ];

  test.each(
    fs
      .readdirSync(ADMIN_LOCALES)
      .filter((file: string): boolean => {
        return file.endsWith(".json");
      })
      .map((file: string): Array<string> => {
        return [file];
      }),
  )("%s has each sentence, with its placeholders", (file: string) => {
    const locale: Record<string, unknown> = JSON.parse(
      fs.readFileSync(path.join(ADMIN_LOCALES, file), "utf8"),
    ) as Record<string, unknown>;

    for (const sentence of sentences) {
      expect(typeof locale[sentence]).toBe("string");
      expect(getTemplatePlaceholders(String(locale[sentence])).sort()).toEqual(
        getTemplatePlaceholders(sentence).sort(),
      );
    }
  });
});
