import InstallationFleetUtil, {
  FleetProbeLoad,
  FleetProbeReplicas,
  InstallationFleet,
} from "../../../Types/InstallationHealth/InstallationFleet";
import { ProbeAutoscaler } from "../../../Types/Probe/ProbeDeployment";
import {
  ProbeReplicaDiagnostics,
  ProbeReplicaIssueKind,
} from "../../../Types/Probe/ProbeReplicaDiagnostics";
import { ProbeReplicaFacts } from "../../../Types/Probe/ProbeReplicaFacts";
import { GlobalRunnerHeartbeats } from "../../../Types/Runner/GlobalRunnerHeartbeats";
import { describe, expect, test } from "@jest/globals";

/*
 * ONEUPTIME HEALTH > FLEET, AS THE SERVER WORKS IT OUT AND THE PAGE READS IT
 * (#12966).
 *
 * The server adds up what a global probe's replicas that report are doing
 * (getReportingReplicas, getProbeLoad); the page reads the answer back
 * (readFleet), never saying more than the server sent, and marks a row with
 * the findings of OneUptime Health that name it (getFindingsOf).
 */

const NOW: Date = new Date("2026-12-05T12:00:00.000Z");

function replica(
  data: Partial<ProbeReplicaDiagnostics> & { instanceId: string },
): ProbeReplicaDiagnostics {
  return {
    hostname: `probe-${data.instanceId}`,
    reportedVersion: "18.4.0",
    reportedAt: new Date(NOW.getTime() - 30 * 1000).toISOString(),
    uptimeSeconds: 3600,
    monitoringWorkers: 4,
    monitorFetchLimit: 10,
    invertedBatching: false,
    monitorSlotsUsed: 0,
    monitorSlotsTotal: 0,
    syntheticSlotsUsed: 0,
    syntheticSlotsTotal: 0,
    syntheticWaiterCount: 0,
    syntheticRejectedCount: 0,
    devicePollSlotsUsed: 0,
    devicePollSlotsTotal: 0,
    devicePollSaturated: false,
    monitorBatcherQueueSize: 0,
    monitorBatcherDroppedCount: 0,
    deviceBatcherQueueSize: 0,
    deviceBatcherDroppedCount: 0,
    eventLoopMaxDriftMs: 0,
    rssBytes: 0,
    heapUsedBytes: 0,
    icmpCapable: true,
    icmpError: null,
    icmpFallbackActive: false,
    playwrightReady: true,
    playwrightError: null,
    devShmFreeBytes: null,
    ...data,
  };
}

describe("a global probe's replicas, added up", () => {
  test("the slots each holds, and the results each has queued and dropped", () => {
    const load: FleetProbeLoad | null = InstallationFleetUtil.getProbeLoad([
      replica({
        instanceId: "a",
        monitorSlotsUsed: 10,
        monitorSlotsTotal: 40,
        syntheticSlotsUsed: 2,
        syntheticSlotsTotal: 4,
        monitorBatcherQueueSize: 5,
        monitorBatcherDroppedCount: 300,
        deviceBatcherDroppedCount: 40,
      }),
      replica({
        instanceId: "b",
        monitorSlotsUsed: 40,
        monitorSlotsTotal: 40,
        devicePollSlotsUsed: 1,
        devicePollSlotsTotal: 8,
        deviceBatcherQueueSize: 2,
      }),
    ]);

    expect(load).toEqual({
      monitorSlotsUsed: 50,
      monitorSlotsTotal: 80,
      syntheticSlotsUsed: 2,
      syntheticSlotsTotal: 4,
      devicePollSlotsUsed: 1,
      devicePollSlotsTotal: 8,
      resultsQueued: 7,
      resultsDropped: 340,
    });
  });

  test("with no replica, there is nothing to add up", () => {
    expect(InstallationFleetUtil.getProbeLoad([])).toBeNull();
  });

  test("a count a replica sent wrong counts as none", () => {
    expect(
      InstallationFleetUtil.getProbeLoad([
        replica({
          instanceId: "a",
          monitorSlotsUsed: Number.NaN,
          monitorSlotsTotal: -4,
          monitorBatcherDroppedCount: Number.POSITIVE_INFINITY,
        }),
      ]),
    ).toMatchObject({
      monitorSlotsUsed: 0,
      monitorSlotsTotal: 0,
      resultsDropped: 0,
    });
  });

  test("only the replicas that reported in the last 3 minutes report", () => {
    const fresh: ProbeReplicaDiagnostics = replica({ instanceId: "a" });
    const gone: ProbeReplicaDiagnostics = replica({
      instanceId: "b",
      reportedAt: new Date(NOW.getTime() - 4 * 60 * 1000).toISOString(),
    });
    const unreadable: ProbeReplicaDiagnostics = replica({
      instanceId: "c",
      reportedAt: "not a time",
    });

    expect(
      InstallationFleetUtil.getReportingReplicas(
        [fresh, gone, unreadable],
        NOW,
      ),
    ).toEqual([fresh]);
  });

  test("counts the replicas that report, the ones in trouble, and what the chart scales them with", () => {
    const helm: ProbeReplicaDiagnostics["helmDeployment"] = {
      valuesPath: "probes.frankfurt",
      autoscaler: ProbeAutoscaler.Keda,
      maxReplicas: 10,
    };

    expect(
      InstallationFleetUtil.getProbeReplicas(
        [
          replica({ instanceId: "a", helmDeployment: helm }),
          // Dropping results is trouble, as OneUptime Health's finding judges it.
          replica({
            instanceId: "b",
            helmDeployment: helm,
            monitorBatcherDroppedCount: 3,
          }),
          /*
           * Stopped 4 minutes ago: neither counted nor added up, though
           * listed while the server keeps its report (#12956).
           */
          replica({
            instanceId: "c",
            helmDeployment: helm,
            monitorBatcherDroppedCount: 50,
            reportedAt: new Date(NOW.getTime() - 4 * 60 * 1000).toISOString(),
          }),
        ],
        NOW,
      ),
    ).toEqual({
      replicaCount: 2,
      unhealthyReplicaCount: 1,
      load: expect.objectContaining({ resultsDropped: 3 }),
      autoscaler: ProbeAutoscaler.Keda,
      maxReplicas: 10,
      replicas: [
        expect.objectContaining({ instanceId: "a", issues: [] }),
        expect.objectContaining({
          instanceId: "b",
          resultsDropped: 3,
          issues: [ProbeReplicaIssueKind.BatcherDrops],
        }),
        expect.objectContaining({
          instanceId: "c",
          resultsDropped: 50,
          issues: [ProbeReplicaIssueKind.BatcherDrops],
        }),
      ],
    });
  });

  test("lists every replica the server keeps, with what it reported, one that stopped a moment ago among them (#12956)", () => {
    // The server keeps a replica's report for 5 minutes (ProbeReplicaDiagnosticsStore), and the findings judge each it keeps.
    const stopped: ProbeReplicaDiagnostics = replica({
      instanceId: "d",
      monitorBatcherDroppedCount: 340,
      eventLoopMaxDriftMs: 4200,
      reportedAt: new Date(NOW.getTime() - 4 * 60 * 1000).toISOString(),
    });
    const probe: FleetProbeReplicas = InstallationFleetUtil.getProbeReplicas(
      [replica({ instanceId: "a" }), stopped],
      NOW,
    );

    // Running now: the one that reported 4 minutes ago no longer counts...
    expect(probe.replicaCount).toBe(1);
    // ...but its findings stand, so it is listed with the numbers they are about.
    expect(
      probe.replicas.map((each: ProbeReplicaFacts): string => {
        return each.instanceId;
      }),
    ).toEqual(["a", "d"]);
    expect(probe.replicas[1]).toMatchObject({
      hostname: "probe-d",
      version: "18.4.0",
      resultsDropped: 340,
      longestStallMs: 4200,
      issues: [
        ProbeReplicaIssueKind.BatcherDrops,
        ProbeReplicaIssueKind.HighEventLoopDrift,
      ],
    });
  });

  test("names no autoscaler when the chart runs none, or its replicas say different things", () => {
    const none: ProbeReplicaDiagnostics = replica({
      instanceId: "a",
      helmDeployment: {
        valuesPath: "probes.frankfurt",
        autoscaler: ProbeAutoscaler.None,
        maxReplicas: null,
      },
    });
    const byHand: ProbeReplicaDiagnostics = replica({ instanceId: "b" });
    const hpa: ProbeReplicaDiagnostics = replica({
      instanceId: "c",
      helmDeployment: {
        valuesPath: "probes.frankfurt",
        autoscaler: ProbeAutoscaler.Hpa,
        maxReplicas: 4,
      },
    });

    expect(InstallationFleetUtil.getProbeReplicas([none], NOW)).toMatchObject({
      autoscaler: null,
      maxReplicas: null,
    });
    expect(
      InstallationFleetUtil.getProbeReplicas([hpa, byHand], NOW),
    ).toMatchObject({ replicaCount: 2, autoscaler: null, maxReplicas: null });
    expect(InstallationFleetUtil.getProbeReplicas([hpa], NOW)).toMatchObject({
      autoscaler: ProbeAutoscaler.Hpa,
      maxReplicas: 4,
    });
  });

  test("a probe with no replica reporting has none, and nothing added up", () => {
    expect(InstallationFleetUtil.getProbeReplicas([], NOW)).toEqual({
      replicaCount: 0,
      unhealthyReplicaCount: 0,
      load: null,
      autoscaler: null,
      maxReplicas: null,
      replicas: [],
    });
  });
});

describe("the global Runners", () => {
  const HEARD: GlobalRunnerHeartbeats = {
    runners: [
      {
        id: "bbbbbbbb-0000-4000-8000-0000000000bb",
        name: "Runner",
        lastAlive: "2026-12-05T11:59:00.000Z",
        markedOfflineAt: null,
      },
      {
        id: "eeeeeeee-0000-4000-8000-0000000000ee",
        name: " ",
        lastAlive: null,
      },
      { id: "", name: "No id", lastAlive: null },
    ],
    silentBefore: "2026-12-05T11:55:00.000Z",
  };

  test("are the ones OneUptime Health hears from, each with the release Health > Versions reads for it", () => {
    expect(
      InstallationFleetUtil.getGlobalRunners({
        heartbeats: HEARD,
        versions: [
          {
            id: "bbbbbbbb-0000-4000-8000-0000000000bb",
            name: "Runner",
            version: "18.4.0",
            isConnected: true,
          },
          // Not heard from: Runbooks and Code may be off, so not listed.
          {
            id: "ffffffff-0000-4000-8000-0000000000ff",
            name: "Other",
            version: "18.1.0",
            isConnected: false,
          },
        ],
      }),
    ).toEqual([
      {
        id: "bbbbbbbb-0000-4000-8000-0000000000bb",
        name: "Runner",
        lastAlive: "2026-12-05T11:59:00.000Z",
        version: "18.4.0",
      },
      // A Runner with no name is named by its id, and one never heard from has no release.
      {
        id: "eeeeeeee-0000-4000-8000-0000000000ee",
        name: "eeeeeeee-0000-4000-8000-0000000000ee",
        lastAlive: null,
        version: null,
      },
    ]);
  });

  test("with the releases unread, are listed with none", () => {
    expect(
      InstallationFleetUtil.getGlobalRunners({
        heartbeats: HEARD,
        versions: null,
      }).map((runner: { version: string | null }): string | null => {
        return runner.version;
      }),
    ).toEqual([null, null]);
  });
});

describe("the answer, as the page reads it", () => {
  const ANSWER: Record<string, unknown> = {
    checkedAt: "2026-12-05T12:00:00.000Z",
    installKind: "kubernetes",
    serverVersion: "18.4.0",
    globalProbes: [
      {
        id: "aaaaaaaa-0000-4000-8000-0000000000aa",
        name: "Frankfurt",
        lastAlive: "2026-12-05T11:59:30.000Z",
        checksLateSince: null,
        checksLastLateAt: null,
        checksLastLateDueAt: null,
        devicePollsLateSince: null,
        devicePollsLastLateAt: null,
        devicePollsLastLateDueAt: null,
        version: "18.3.0",
        replicaCount: 3,
        unhealthyReplicaCount: 1,
        load: {
          monitorSlotsUsed: 50,
          monitorSlotsTotal: 80,
          syntheticSlotsUsed: 0,
          syntheticSlotsTotal: 4,
          devicePollSlotsUsed: 0,
          devicePollSlotsTotal: 0,
          resultsQueued: 7,
          resultsDropped: 340,
        },
        autoscaler: "keda",
        maxReplicas: 10,
        replicas: [
          {
            instanceId: "probe-frankfurt-1",
            hostname: "probe-frankfurt-1",
            version: "18.3.0",
            reportedAt: "2026-12-05T11:59:30.000Z",
            startedAt: "2026-12-05T09:59:30.000Z",
            monitoringWorkers: 4,
            monitorFetchLimit: 50,
            monitorSlotsUsed: 25,
            monitorSlotsTotal: 40,
            syntheticSlotsUsed: 0,
            syntheticSlotsTotal: 2,
            syntheticWaiting: 0,
            syntheticRefused: 0,
            devicePollSlotsUsed: 0,
            devicePollSlotsTotal: 0,
            resultsQueued: 7,
            resultsDropped: 340,
            longestStallMs: 120,
            rssBytes: 800000000,
            heapUsedBytes: 250000000,
            ping: "native",
            pingError: null,
            browserReady: true,
            browserError: null,
            devShmFreeBytes: null,
            issues: ["batcher_drops"],
          },
        ],
      },
    ],
    globalRunners: [
      {
        id: "bbbbbbbb-0000-4000-8000-0000000000bb",
        name: "Runner",
        lastAlive: null,
        version: null,
      },
    ],
  };

  test("reads every row as the server wrote it", () => {
    const fleet: InstallationFleet | null =
      InstallationFleetUtil.readFleet(ANSWER);

    expect(fleet).toEqual(ANSWER);
    expect(fleet!.globalProbes![0]!.autoscaler).toBe(ProbeAutoscaler.Keda);
  });

  test("a list it could not read stays unread, never empty", () => {
    expect(
      InstallationFleetUtil.readFleet({
        ...ANSWER,
        globalProbes: null,
        globalRunners: "no",
      }),
    ).toMatchObject({ globalProbes: null, globalRunners: null });
  });

  test("a row with no id is left out; a name or count it cannot read is the id, or none", () => {
    const fleet: InstallationFleet | null = InstallationFleetUtil.readFleet({
      ...ANSWER,
      globalProbes: [
        { name: "No id" },
        {
          id: "cccccccc-0000-4000-8000-0000000000cc",
          replicaCount: "3",
          autoscaler: "cron",
          maxReplicas: -1,
          load: "busy",
        },
      ],
    });

    expect(fleet!.globalProbes).toEqual([
      {
        id: "cccccccc-0000-4000-8000-0000000000cc",
        name: "cccccccc-0000-4000-8000-0000000000cc",
        lastAlive: null,
        checksLateSince: null,
        checksLastLateAt: null,
        checksLastLateDueAt: null,
        devicePollsLateSince: null,
        devicePollsLastLateAt: null,
        devicePollsLastLateDueAt: null,
        version: null,
        replicaCount: 0,
        unhealthyReplicaCount: 0,
        load: null,
        autoscaler: null,
        maxReplicas: null,
        replicas: [],
      },
    ]);
  });

  test.each([
    ["nothing", undefined],
    ["a list", []],
    ["no time it was checked", { globalProbes: [] }],
  ])("%s is not an answer", (_label: string, value: unknown) => {
    expect(InstallationFleetUtil.readFleet(value)).toBeNull();
  });
});

describe("the findings that name a row", () => {
  const PROBE: string = "aaaaaaaa-0000-4000-8000-0000000000aa";
  const FINDINGS: Array<{ id: string }> = [
    { id: `global-probe-release-${PROBE}` },
    { id: "postgres-unreachable" },
    { id: `probe-replica-degraded-${PROBE.toUpperCase()}` },
    { id: "global-runner-silent-bbbbbbbb-0000-4000-8000-0000000000bb" },
    { id: `setup-${PROBE}-not-this-one-${PROBE}x` },
  ];

  test("are those whose id ends with its id, in the order they came", () => {
    expect(InstallationFleetUtil.getFindingsOf(PROBE, FINDINGS)).toEqual([
      { id: `global-probe-release-${PROBE}` },
      { id: `probe-replica-degraded-${PROBE.toUpperCase()}` },
    ]);
  });

  test("a row with no id is named by none", () => {
    expect(InstallationFleetUtil.getFindingsOf(" ", FINDINGS)).toEqual([]);
  });
});
