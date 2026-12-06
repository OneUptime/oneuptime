import { describe, expect, test } from "@jest/globals";
import {
  getProbeReplicasAnswer,
  parseProbeReplicasAnswer,
  PROBE_REPLICA_ISSUE_LABELS,
  ProbeReplicasAnswer,
  UNCHECKED_PROBE_REPLICAS,
} from "../../../Types/InstallationHealth/ProbeReplicas";
import {
  evaluateProbeReplicaDiagnostics,
  ProbeReplicaDiagnostics,
  ProbeReplicaIssueKind,
} from "../../../Types/Probe/ProbeReplicaDiagnostics";
import { ProbeReplicaPing } from "../../../Types/Probe/ProbeReplicaFacts";

/*
 * The Global Probes page's "Probe replicas" card (#12791): each copy of
 * each connected probe, with its hostname, version, last report and what
 * is wrong with it - and what it reported (#12956).
 */

function replica(
  overrides: Partial<ProbeReplicaDiagnostics> = {},
): ProbeReplicaDiagnostics {
  return {
    instanceId: "probe-one-7f9c",
    hostname: "probe-one-7f9c",
    reportedVersion: "18.4.0",
    reportedAt: "2026-12-04T10:00:00.000Z",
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

describe("each copy of each probe", () => {
  test("lists each copy's hostname, version, last report and what is wrong with it, by name", () => {
    const usEast: Array<ProbeReplicaDiagnostics> = [
      replica({
        instanceId: "b",
        hostname: "probe-one-bbbb",
        eventLoopMaxDriftMs: 3000,
        monitorBatcherDroppedCount: 4,
      }),
      replica({ instanceId: "a", hostname: "probe-one-aaaa" }),
    ];
    const answer: ProbeReplicasAnswer = getProbeReplicasAnswer({
      probes: [
        {
          probeId: "p-2",
          probeName: "US-West",
          replicas: [],
          evaluation: evaluateProbeReplicaDiagnostics([]),
        },
        {
          probeId: "p-1",
          probeName: "US-East",
          replicas: usEast,
          evaluation: evaluateProbeReplicaDiagnostics(usEast),
        },
      ],
      totalReplicaCount: 2,
      unhealthyReplicaCount: 1,
      issueCountsByKind: {},
    });

    expect(answer).toEqual({
      checked: true,
      probes: [
        {
          probeId: "p-1",
          probeName: "US-East",
          replicas: [
            {
              instanceId: "a",
              hostname: "probe-one-aaaa",
              version: "18.4.0",
              reportedAt: "2026-12-04T10:00:00.000Z",
              issues: [],
              // And what it reported, drawn under its row (#12956).
              facts: expect.objectContaining({
                instanceId: "a",
                monitorSlotsUsed: 1,
                monitorSlotsTotal: 50,
                resultsDropped: 0,
                longestStallMs: 20,
                issues: [],
              }),
            },
            {
              instanceId: "b",
              hostname: "probe-one-bbbb",
              version: "18.4.0",
              reportedAt: "2026-12-04T10:00:00.000Z",
              issues: [
                ProbeReplicaIssueKind.BatcherDrops,
                ProbeReplicaIssueKind.HighEventLoopDrift,
              ],
              facts: expect.objectContaining({
                instanceId: "b",
                resultsDropped: 4,
                longestStallMs: 3000,
                issues: [
                  ProbeReplicaIssueKind.BatcherDrops,
                  ProbeReplicaIssueKind.HighEventLoopDrift,
                ],
              }),
            },
          ],
        },
        { probeId: "p-2", probeName: "US-West", replicas: [] },
      ],
    });
  });

  test("each copy carries what it reported, which the browser reads back as it was (#12956)", () => {
    const copies: Array<ProbeReplicaDiagnostics> = [
      replica({
        instanceId: "c",
        hostname: "probe-one-cccc",
        syntheticSlotsUsed: 4,
        syntheticWaiterCount: 12,
        icmpFallbackActive: true,
        icmpError: "socket: Operation not permitted",
      }),
    ];
    const answer: ProbeReplicasAnswer = getProbeReplicasAnswer({
      probes: [
        {
          probeId: "p-1",
          probeName: "US-East",
          replicas: copies,
          evaluation: evaluateProbeReplicaDiagnostics(copies),
        },
      ],
      totalReplicaCount: 1,
      unhealthyReplicaCount: 1,
      issueCountsByKind: {},
    });

    expect(answer.probes[0]!.replicas[0]!.facts).toMatchObject({
      hostname: "probe-one-cccc",
      // Started an hour before its report.
      startedAt: "2026-12-04T09:00:00.000Z",
      syntheticSlotsUsed: 4,
      syntheticSlotsTotal: 4,
      syntheticWaiting: 12,
      ping: ProbeReplicaPing.Fallback,
      pingError: "socket: Operation not permitted",
    });
    expect(
      parseProbeReplicasAnswer(JSON.parse(JSON.stringify(answer)) as unknown),
    ).toEqual(answer);
  });

  test("says when PostgreSQL or Valkey did not answer", () => {
    expect(getProbeReplicasAnswer(null)).toEqual(UNCHECKED_PROBE_REPLICAS);
    expect(UNCHECKED_PROBE_REPLICAS.checked).toBe(false);
  });

  test("every kind of trouble has its words on the card", () => {
    for (const kind of Object.values(ProbeReplicaIssueKind)) {
      expect(PROBE_REPLICA_ISSUE_LABELS[kind]).toBeTruthy();
    }
  });
});

describe("the answer the browser reads", () => {
  test("keeps what the server said, and leaves out a copy without its name or an unknown issue", () => {
    expect(
      parseProbeReplicasAnswer({
        checked: true,
        probes: [
          {
            probeId: "p-1",
            probeName: "US-East",
            replicas: [
              {
                instanceId: "a",
                hostname: "probe-one-aaaa",
                version: "18.4.0",
                reportedAt: "2026-12-04T10:00:00.000Z",
                issues: ["batcher_drops", "something_new", 3],
              },
              { instanceId: "b", hostname: "" },
              "probe-one-cccc",
            ],
          },
          { probeId: "p-2" },
        ],
      }),
    ).toEqual({
      checked: true,
      probes: [
        {
          probeId: "p-1",
          probeName: "US-East",
          replicas: [
            {
              instanceId: "a",
              hostname: "probe-one-aaaa",
              version: "18.4.0",
              reportedAt: "2026-12-04T10:00:00.000Z",
              issues: [ProbeReplicaIssueKind.BatcherDrops],
            },
          ],
        },
      ],
    });
  });

  test("is no answer when it is not one", () => {
    expect(parseProbeReplicasAnswer(null)).toBeNull();
    expect(parseProbeReplicasAnswer({ probes: [] })).toBeNull();
    expect(parseProbeReplicasAnswer("<html>")).toBeNull();
  });
});
