import { describe, expect, test } from "@jest/globals";
import {
  MAX_REPLICA_DIAGNOSTICS_ERROR_LENGTH,
  MAX_REPLICA_DIAGNOSTICS_HOSTNAME_LENGTH,
  MAX_REPLICA_DIAGNOSTICS_ID_LENGTH,
  MAX_REPLICA_DIAGNOSTICS_VERSION_LENGTH,
  PROBE_REPLICA_DIAGNOSTICS_HIGH_EVENT_LOOP_DRIFT_MS,
  PROBE_REPLICA_DIAGNOSTICS_MIN_DEV_SHM_FREE_BYTES,
  ProbeReplicaDiagnostics,
  ProbeReplicaEvaluation,
  ProbeReplicaIssueKind,
  evaluateProbeReplicaDiagnostics,
  getProbeConfigEnvPrefix,
  isInvertedMonitorBatching,
  parseProbeReplicaDiagnostics,
  readProbeConfigEnvPrefix,
} from "../../../Types/Probe/ProbeReplicaDiagnostics";

function makeHealthyReplica(
  overrides: Partial<ProbeReplicaDiagnostics> = {},
): ProbeReplicaDiagnostics {
  return {
    instanceId: "replica-1",
    hostname: "probe-pod-0",
    reportedVersion: "18.2.1",
    reportedAt: "2026-12-02T12:00:00.000Z",
    uptimeSeconds: 3600,
    monitoringWorkers: 10,
    monitorFetchLimit: 50,
    invertedBatching: false,
    monitorSlotsUsed: 12,
    monitorSlotsTotal: 500,
    syntheticSlotsUsed: 1,
    syntheticSlotsTotal: 4,
    syntheticWaiterCount: 0,
    syntheticRejectedCount: 0,
    devicePollSlotsUsed: 4,
    devicePollSlotsTotal: 25,
    devicePollSaturated: false,
    monitorBatcherQueueSize: 0,
    monitorBatcherDroppedCount: 0,
    deviceBatcherQueueSize: 0,
    deviceBatcherDroppedCount: 0,
    eventLoopMaxDriftMs: 25,
    rssBytes: 256 * 1024 * 1024,
    heapUsedBytes: 128 * 1024 * 1024,
    icmpCapable: true,
    icmpError: null,
    icmpFallbackActive: false,
    playwrightReady: true,
    playwrightError: null,
    devShmFreeBytes: 256 * 1024 * 1024,
    ...overrides,
  };
}

describe("isInvertedMonitorBatching", () => {
  test("returns true only when workers > 10 and fetchLimit < 10", () => {
    expect(
      isInvertedMonitorBatching({
        monitoringWorkers: 11,
        monitorFetchLimit: 9,
      }),
    ).toBe(true);
    expect(
      isInvertedMonitorBatching({
        monitoringWorkers: 50,
        monitorFetchLimit: 2,
      }),
    ).toBe(true);
    expect(
      isInvertedMonitorBatching({
        monitoringWorkers: 10,
        monitorFetchLimit: 9,
      }),
    ).toBe(false);
    expect(
      isInvertedMonitorBatching({
        monitoringWorkers: 11,
        monitorFetchLimit: 10,
      }),
    ).toBe(false);
    expect(
      isInvertedMonitorBatching({
        monitoringWorkers: 10,
        monitorFetchLimit: 50,
      }),
    ).toBe(false);
    expect(
      isInvertedMonitorBatching({
        monitoringWorkers: Number.NaN,
        monitorFetchLimit: 1,
      }),
    ).toBe(false);
  });
});

describe("parseProbeReplicaDiagnostics", () => {
  const NOW: Date = new Date("2026-12-02T12:00:00.000Z");

  test("rejects non-objects and payloads without a usable instanceId", () => {
    expect(parseProbeReplicaDiagnostics(null, NOW)).toBeNull();
    expect(parseProbeReplicaDiagnostics(undefined, NOW)).toBeNull();
    expect(parseProbeReplicaDiagnostics("string", NOW)).toBeNull();
    expect(parseProbeReplicaDiagnostics([], NOW)).toBeNull();
    expect(parseProbeReplicaDiagnostics({}, NOW)).toBeNull();
    expect(parseProbeReplicaDiagnostics({ instanceId: "   " }, NOW)).toBeNull();
  });

  test("keeps that a probe does not check its internet access, and only that (#16655)", () => {
    const read: (said: unknown) => ProbeReplicaDiagnostics | null = (
      said: unknown,
    ): ProbeReplicaDiagnostics | null => {
      return parseProbeReplicaDiagnostics(
        { instanceId: "replica-1", internetAccessCheckEnabled: said },
        NOW,
      );
    };

    expect(read(false)?.internetAccessCheckEnabled).toBe(false);

    // One that checks it, or is from before it could be turned off.
    for (const said of [true, undefined, null, "false", 0]) {
      expect(read(said)).not.toBeNull();
      expect(read(said)).not.toHaveProperty("internetAccessCheckEnabled");
    }
  });

  test("bounds string lengths, clamps negative/invalid numbers, and defaults missing fields safely", () => {
    const parsed: ProbeReplicaDiagnostics | null = parseProbeReplicaDiagnostics(
      {
        instanceId: "a".repeat(MAX_REPLICA_DIAGNOSTICS_ID_LENGTH + 50),
        hostname: "h".repeat(MAX_REPLICA_DIAGNOSTICS_HOSTNAME_LENGTH + 50),
        reportedVersion: "v".repeat(
          MAX_REPLICA_DIAGNOSTICS_VERSION_LENGTH + 50,
        ),
        reportedAt: "not-a-date",
        uptimeSeconds: -10,
        monitoringWorkers: 25,
        monitorFetchLimit: 4,
        invertedBatching: false,
        monitorSlotsUsed: 3.9,
        monitorSlotsTotal: Number.POSITIVE_INFINITY,
        icmpError: "e".repeat(MAX_REPLICA_DIAGNOSTICS_ERROR_LENGTH + 100),
        playwrightError: "p".repeat(MAX_REPLICA_DIAGNOSTICS_ERROR_LENGTH + 100),
        devShmFreeBytes: -5,
      },
      NOW,
    );

    expect(parsed).not.toBeNull();
    expect(parsed!.instanceId).toHaveLength(MAX_REPLICA_DIAGNOSTICS_ID_LENGTH);
    expect(parsed!.hostname).toHaveLength(
      MAX_REPLICA_DIAGNOSTICS_HOSTNAME_LENGTH,
    );
    expect(parsed!.reportedVersion).toHaveLength(
      MAX_REPLICA_DIAGNOSTICS_VERSION_LENGTH,
    );
    expect(parsed!.reportedAt).toBe(NOW.toISOString());
    expect(parsed!.uptimeSeconds).toBe(0);
    expect(parsed!.invertedBatching).toBe(true);
    expect(parsed!.monitorSlotsUsed).toBe(3);
    expect(parsed!.monitorSlotsTotal).toBe(0);
    expect(parsed!.icmpError).toHaveLength(
      MAX_REPLICA_DIAGNOSTICS_ERROR_LENGTH,
    );
    expect(parsed!.icmpCapable).toBe(false);
    expect(parsed!.playwrightError).toHaveLength(
      MAX_REPLICA_DIAGNOSTICS_ERROR_LENGTH,
    );
    expect(parsed!.playwrightReady).toBe(false);
    expect(parsed!.devShmFreeBytes).toBeNull();
  });

  /*
   * Whose settings in config.env a Docker Compose probe is set by (#11880):
   * OneUptime Health's fix names that probe's own setting by it, so only a
   * GLOBAL_PROBE_n prefix is kept, and nothing is kept for anything else.
   */
  test.each([
    ["probe-1's", "GLOBAL_PROBE_1", "GLOBAL_PROBE_1"],
    ["probe-2's", "GLOBAL_PROBE_2", "GLOBAL_PROBE_2"],
    ["a third probe's", "GLOBAL_PROBE_12", "GLOBAL_PROBE_12"],
    ["one with spaces around it", "  GLOBAL_PROBE_2 ", "GLOBAL_PROBE_2"],
  ])(
    "keeps %s settings prefix",
    (_what: string, reported: string, kept: string) => {
      expect(
        parseProbeReplicaDiagnostics(
          { instanceId: "replica-1", configEnvPrefix: reported },
          NOW,
        )!.configEnvPrefix,
      ).toBe(kept);
      expect(readProbeConfigEnvPrefix(reported)).toBe(kept);
    },
  );

  test.each([
    ["nothing", undefined],
    ["null", null],
    ["a number", 2],
    ["an empty string", ""],
    [
      "a setting, not its prefix",
      "GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY",
    ],
    ["lower case", "global_probe_2"],
    ["no number", "GLOBAL_PROBE_"],
    ["probe zero", "GLOBAL_PROBE_0"],
    ["too long a number", "GLOBAL_PROBE_1234"],
    ["words around it", "raise GLOBAL_PROBE_2 instead"],
    ["markup", "<b>GLOBAL_PROBE_2</b>"],
  ])("keeps no settings prefix for %s", (_what: string, reported: unknown) => {
    const parsed: ProbeReplicaDiagnostics | null = parseProbeReplicaDiagnostics(
      { instanceId: "replica-1", configEnvPrefix: reported },
      NOW,
    );

    expect(parsed).not.toBeNull();
    expect(parsed).not.toHaveProperty("configEnvPrefix");
    expect(readProbeConfigEnvPrefix(reported)).toBeNull();
  });
});

describe("getProbeConfigEnvPrefix", () => {
  const NOW: Date = new Date("2026-12-02T12:00:00.000Z");
  const WITHIN_MS: number = 3 * 60 * 1000;

  test("is the one prefix every copy heard from within the window says, and null otherwise", () => {
    const probe2: ProbeReplicaDiagnostics = makeHealthyReplica({
      configEnvPrefix: "GLOBAL_PROBE_2",
    });
    const stale: ProbeReplicaDiagnostics = makeHealthyReplica({
      instanceId: "replica-old",
      reportedAt: "2026-12-02T11:50:00.000Z",
      configEnvPrefix: "GLOBAL_PROBE_1",
    });

    expect(
      getProbeConfigEnvPrefix({
        replicas: [probe2, { ...probe2, instanceId: "replica-2" }],
        now: NOW,
        withinMs: WITHIN_MS,
      }),
    ).toBe("GLOBAL_PROBE_2");
    // One that went in a restart is not counted.
    expect(
      getProbeConfigEnvPrefix({
        replicas: [stale, probe2],
        now: NOW,
        withinMs: WITHIN_MS,
      }),
    ).toBe("GLOBAL_PROBE_2");
    expect(
      getProbeConfigEnvPrefix({ replicas: [], now: NOW, withinMs: WITHIN_MS }),
    ).toBeNull();
    expect(
      getProbeConfigEnvPrefix({
        replicas: [stale],
        now: NOW,
        withinMs: WITHIN_MS,
      }),
    ).toBeNull();
    // A copy without one, or with another, and OneUptime cannot tell.
    expect(
      getProbeConfigEnvPrefix({
        replicas: [probe2, makeHealthyReplica({ instanceId: "replica-2" })],
        now: NOW,
        withinMs: WITHIN_MS,
      }),
    ).toBeNull();
    expect(
      getProbeConfigEnvPrefix({
        replicas: [
          probe2,
          makeHealthyReplica({
            instanceId: "replica-2",
            configEnvPrefix: "GLOBAL_PROBE_1",
          }),
        ],
        now: NOW,
        withinMs: WITHIN_MS,
      }),
    ).toBeNull();
  });
});

describe("evaluateProbeReplicaDiagnostics", () => {
  test("reports all replicas healthy when no issues are present", () => {
    const evaluation: ProbeReplicaEvaluation = evaluateProbeReplicaDiagnostics([
      makeHealthyReplica({ instanceId: "r-1", hostname: "probe-0" }),
      makeHealthyReplica({ instanceId: "r-2", hostname: "probe-1" }),
    ]);

    expect(evaluation.replicaCount).toBe(2);
    expect(evaluation.healthyReplicaCount).toBe(2);
    expect(evaluation.unhealthyReplicaCount).toBe(0);
    expect(evaluation.issues).toEqual([]);
    expect(evaluation.issueCountsByKind).toEqual({});
  });

  test("detects every unhealthy replica condition and aggregates counts accurately", () => {
    const replicas: Array<ProbeReplicaDiagnostics> = [
      makeHealthyReplica({ instanceId: "healthy-1", hostname: "probe-ok" }),
      makeHealthyReplica({
        instanceId: "bad-config",
        hostname: "probe-config",
        monitoringWorkers: 30,
        monitorFetchLimit: 5,
        invertedBatching: true,
      }),
      makeHealthyReplica({
        instanceId: "bad-icmp",
        hostname: "probe-icmp",
        icmpCapable: false,
        icmpError: "Operation not permitted (CAP_NET_RAW)",
        icmpFallbackActive: true,
      }),
      makeHealthyReplica({
        instanceId: "bad-playwright-shm",
        hostname: "probe-pw",
        playwrightReady: false,
        playwrightError: "Chrome executable path not found.",
        devShmFreeBytes: PROBE_REPLICA_DIAGNOSTICS_MIN_DEV_SHM_FREE_BYTES - 1,
      }),
      makeHealthyReplica({
        instanceId: "saturated",
        hostname: "probe-sat",
        syntheticSlotsUsed: 4,
        syntheticSlotsTotal: 4,
        syntheticWaiterCount: 8,
        syntheticRejectedCount: 3,
        devicePollSlotsUsed: 25,
        devicePollSlotsTotal: 25,
        devicePollSaturated: true,
        monitorBatcherDroppedCount: 2,
        eventLoopMaxDriftMs: PROBE_REPLICA_DIAGNOSTICS_HIGH_EVENT_LOOP_DRIFT_MS,
      }),
    ];

    const evaluation: ProbeReplicaEvaluation =
      evaluateProbeReplicaDiagnostics(replicas);

    expect(evaluation.replicaCount).toBe(5);
    expect(evaluation.healthyReplicaCount).toBe(1);
    expect(evaluation.unhealthyReplicaCount).toBe(4);
    expect(evaluation.issueCountsByKind).toEqual({
      [ProbeReplicaIssueKind.InvertedBatching]: 1,
      [ProbeReplicaIssueKind.IcmpUnavailable]: 1,
      [ProbeReplicaIssueKind.PlaywrightNotReady]: 1,
      [ProbeReplicaIssueKind.LowDevShm]: 1,
      [ProbeReplicaIssueKind.SyntheticSaturated]: 1,
      [ProbeReplicaIssueKind.DevicePollSaturated]: 1,
      [ProbeReplicaIssueKind.BatcherDrops]: 1,
      [ProbeReplicaIssueKind.HighEventLoopDrift]: 1,
    });

    const kinds: Array<ProbeReplicaIssueKind> = evaluation.issues.map(
      (issue: { kind: ProbeReplicaIssueKind }): ProbeReplicaIssueKind => {
        return issue.kind;
      },
    );
    expect(kinds).toContain(ProbeReplicaIssueKind.InvertedBatching);
    expect(kinds).toContain(ProbeReplicaIssueKind.IcmpUnavailable);
    expect(kinds).toContain(ProbeReplicaIssueKind.PlaywrightNotReady);
    expect(kinds).toContain(ProbeReplicaIssueKind.LowDevShm);
    expect(kinds).toContain(ProbeReplicaIssueKind.SyntheticSaturated);
    expect(kinds).toContain(ProbeReplicaIssueKind.DevicePollSaturated);
    expect(kinds).toContain(ProbeReplicaIssueKind.BatcherDrops);
    expect(kinds).toContain(ProbeReplicaIssueKind.HighEventLoopDrift);

    // Critical severity for synthetic rejections and batcher drops.
    const synthIssue: { severity: string } | undefined = evaluation.issues.find(
      (i: { kind: ProbeReplicaIssueKind }): boolean => {
        return i.kind === ProbeReplicaIssueKind.SyntheticSaturated;
      },
    );
    expect(synthIssue?.severity).toBe("critical");

    const dropIssue: { severity: string } | undefined = evaluation.issues.find(
      (i: { kind: ProbeReplicaIssueKind }): boolean => {
        return i.kind === ProbeReplicaIssueKind.BatcherDrops;
      },
    );
    expect(dropIssue?.severity).toBe("critical");
  });

  test("flags device batcher drops and synthetic queue saturation without rejections", () => {
    const evaluation: ProbeReplicaEvaluation = evaluateProbeReplicaDiagnostics([
      makeHealthyReplica({
        instanceId: "r-wait",
        syntheticSlotsUsed: 4,
        syntheticSlotsTotal: 4,
        syntheticWaiterCount: 2,
        syntheticRejectedCount: 0,
        deviceBatcherDroppedCount: 5,
      }),
    ]);

    expect(evaluation.unhealthyReplicaCount).toBe(1);
    expect(evaluation.issueCountsByKind).toEqual({
      [ProbeReplicaIssueKind.SyntheticSaturated]: 1,
      [ProbeReplicaIssueKind.BatcherDrops]: 1,
    });
    expect(
      evaluation.issues.find((i: { kind: ProbeReplicaIssueKind }): boolean => {
        return i.kind === ProbeReplicaIssueKind.SyntheticSaturated;
      })?.severity,
    ).toBe("warning");
  });

  test("a saturated synthetic lane says to give the probe more memory first, and the concurrency only for a probe without a memory limit (#12515)", () => {
    const recommendation: string | undefined = evaluateProbeReplicaDiagnostics([
      makeHealthyReplica({
        instanceId: "r-full",
        syntheticSlotsUsed: 1,
        syntheticSlotsTotal: 1,
        syntheticWaiterCount: 3,
        syntheticRejectedCount: 0,
      }),
    ]).issues.find((i: { kind: ProbeReplicaIssueKind }): boolean => {
      return i.kind === ProbeReplicaIssueKind.SyntheticSaturated;
    })?.recommendation;

    expect(recommendation).toBe(
      "Give the probe more memory, or scale probe replicas. A probe without a memory limit can also raise PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY and PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE.",
    );
    expect(recommendation!.indexOf("more memory")).toBeLessThan(
      recommendation!.indexOf("PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY"),
    );
  });
});
