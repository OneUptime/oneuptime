import {
  ProbeReplicaDiagnostics,
  ProbeReplicaIssue,
  ProbeReplicaIssueKind,
  evaluateProbeReplicaDiagnostics,
} from "../../../Types/Probe/ProbeReplicaDiagnostics";
import ProbeReplicaFactsUtil, {
  ProbeReplicaFacts,
  ProbeReplicaPing,
} from "../../../Types/Probe/ProbeReplicaFacts";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT ONE REPLICA OF A PROBE REPORTS, AS THE GLOBAL PROBES PAGE SHOWS IT
 * (#12956): the numbers OneUptime Health's findings are about, with the
 * trouble it finds in them, and read back from JSON as the page reads it.
 */

function replica(
  data: Partial<ProbeReplicaDiagnostics> = {},
): ProbeReplicaDiagnostics {
  return {
    instanceId: "probe-frankfurt-7d9f-abc12",
    hostname: "probe-frankfurt-7d9f-abc12",
    reportedVersion: "18.4.0",
    reportedAt: "2026-12-05T11:59:30.000Z",
    uptimeSeconds: 7260,
    monitoringWorkers: 4,
    monitorFetchLimit: 50,
    invertedBatching: false,
    monitorSlotsUsed: 30,
    monitorSlotsTotal: 40,
    syntheticSlotsUsed: 4,
    syntheticSlotsTotal: 4,
    syntheticWaiterCount: 12,
    syntheticRejectedCount: 0,
    devicePollSlotsUsed: 2,
    devicePollSlotsTotal: 8,
    devicePollSaturated: false,
    monitorBatcherQueueSize: 3,
    monitorBatcherDroppedCount: 300,
    deviceBatcherQueueSize: 1,
    deviceBatcherDroppedCount: 40,
    eventLoopMaxDriftMs: 4200,
    rssBytes: 900 * 1000 * 1000,
    heapUsedBytes: 300 * 1000 * 1000,
    icmpCapable: true,
    icmpError: null,
    icmpFallbackActive: false,
    playwrightReady: true,
    playwrightError: null,
    devShmFreeBytes: 512 * 1024 * 1024,
    ...data,
  };
}

function factsOf(data: Partial<ProbeReplicaDiagnostics>): ProbeReplicaFacts {
  const each: ProbeReplicaDiagnostics = replica(data);

  return ProbeReplicaFactsUtil.getFacts(
    each,
    evaluateProbeReplicaDiagnostics([each]).issues,
  );
}

describe("what a replica reported", () => {
  test("is its numbers, with the trouble OneUptime Health finds in them", () => {
    expect(factsOf({})).toEqual({
      instanceId: "probe-frankfurt-7d9f-abc12",
      hostname: "probe-frankfurt-7d9f-abc12",
      version: "18.4.0",
      reportedAt: "2026-12-05T11:59:30.000Z",
      // 7,260 seconds before it reported.
      startedAt: "2026-12-05T09:58:30.000Z",
      monitoringWorkers: 4,
      monitorFetchLimit: 50,
      monitorSlotsUsed: 30,
      monitorSlotsTotal: 40,
      syntheticSlotsUsed: 4,
      syntheticSlotsTotal: 4,
      syntheticWaiting: 12,
      syntheticRefused: 0,
      devicePollSlotsUsed: 2,
      devicePollSlotsTotal: 8,
      resultsQueued: 4,
      resultsDropped: 340,
      longestStallMs: 4200,
      rssBytes: 900 * 1000 * 1000,
      heapUsedBytes: 300 * 1000 * 1000,
      ping: ProbeReplicaPing.Native,
      pingError: null,
      browserReady: true,
      browserError: null,
      devShmFreeBytes: 512 * 1024 * 1024,
      issues: [
        ProbeReplicaIssueKind.SyntheticSaturated,
        ProbeReplicaIssueKind.BatcherDrops,
        ProbeReplicaIssueKind.HighEventLoopDrift,
      ],
    });
  });

  test("takes only its own trouble, once a kind", () => {
    const each: ProbeReplicaDiagnostics = replica();
    const other: ProbeReplicaDiagnostics = replica({
      instanceId: "probe-frankfurt-other",
      hostname: "probe-frankfurt-other",
      icmpCapable: false,
    });
    const issues: Array<ProbeReplicaIssue> = evaluateProbeReplicaDiagnostics([
      each,
      other,
    ]).issues;

    expect(
      ProbeReplicaFactsUtil.getFacts(each, [...issues, ...issues]).issues,
    ).toEqual([
      ProbeReplicaIssueKind.SyntheticSaturated,
      ProbeReplicaIssueKind.BatcherDrops,
      ProbeReplicaIssueKind.HighEventLoopDrift,
    ]);
  });

  test("says how it pings: with ICMP, over TCP port 80 instead, or not at all", () => {
    expect(factsOf({}).ping).toBe(ProbeReplicaPing.Native);
    expect(factsOf({ icmpFallbackActive: true, icmpCapable: false }).ping).toBe(
      ProbeReplicaPing.Fallback,
    );
    expect(
      factsOf({ icmpCapable: false, icmpError: "EPERM: raw sockets" }),
    ).toMatchObject({
      ping: ProbeReplicaPing.Unavailable,
      pingError: "EPERM: raw sockets",
    });
  });

  test("says the browser is not ready when it says why", () => {
    expect(
      factsOf({ playwrightReady: true, playwrightError: "chromium missing" }),
    ).toMatchObject({ browserReady: false, browserError: "chromium missing" });
  });

  test("reads the release it reports, as the Version column does", () => {
    expect(factsOf({ reportedVersion: "18.4.0" }).version).toBe("18.4.0");
    expect(factsOf({ reportedVersion: "unknown" }).version).toBe("unknown");
    expect(factsOf({ reportedVersion: null }).version).toBeNull();
  });

  test("says since when it runs only when it says when it reported", () => {
    expect(factsOf({ reportedAt: "not a time" })).toMatchObject({
      reportedAt: null,
      startedAt: null,
    });
  });
});

describe("what the page reads back", () => {
  test("is what was sent", () => {
    const facts: ProbeReplicaFacts = factsOf({});

    expect(
      ProbeReplicaFactsUtil.readFacts(JSON.parse(JSON.stringify(facts))),
    ).toEqual(facts);
  });

  test("leaves out what is not a replica's, and what it does not know", () => {
    expect(ProbeReplicaFactsUtil.readFacts(null)).toBeNull();
    expect(ProbeReplicaFactsUtil.readFacts([])).toBeNull();
    expect(ProbeReplicaFactsUtil.readFacts({ hostname: "x" })).toBeNull();

    expect(
      ProbeReplicaFactsUtil.readFacts({
        instanceId: "a",
        resultsDropped: -4,
        longestStallMs: "slow",
        startedAt: "yesterday",
        ping: "carrier pigeon",
        devShmFreeBytes: -1,
        issues: ["batcher_drops", "not_a_kind", 7],
      }),
    ).toMatchObject({
      instanceId: "a",
      hostname: "a",
      resultsDropped: 0,
      longestStallMs: 0,
      startedAt: null,
      ping: ProbeReplicaPing.Native,
      devShmFreeBytes: null,
      issues: [ProbeReplicaIssueKind.BatcherDrops],
    });
  });
});
