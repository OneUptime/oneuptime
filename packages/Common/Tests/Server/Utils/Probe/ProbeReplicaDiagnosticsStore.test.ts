import ProbeReplicaDiagnosticsStore, {
  PROBE_REPLICA_DIAGNOSTICS_KEY_PREFIX,
} from "../../../../Server/Utils/Probe/ProbeReplicaDiagnosticsStore";
import {
  PROBE_REPLICA_DIAGNOSTICS_MAX_REPLICAS_PER_PROBE,
  PROBE_REPLICA_DIAGNOSTICS_TTL_SECONDS,
  ProbeFleetDiagnosticsSummary,
  ProbeReplicaDiagnostics,
  ProbeReplicaIssueKind,
} from "../../../../Types/Probe/ProbeReplicaDiagnostics";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

const mockRedisState: {
  connected: boolean;
  hashes: Map<string, Record<string, string>>;
  expiries: Map<string, number>;
  failNext: boolean;
} = {
  connected: true,
  hashes: new Map(),
  expiries: new Map(),
  failNext: false,
};

const fakeRedisClient: {
  hset: (key: string, field: string, value: string) => Promise<number>;
  expire: (key: string, ttl: number) => Promise<number>;
  hlen: (key: string) => Promise<number>;
  hgetall: (key: string) => Promise<Record<string, string>>;
  hdel: (key: string, ...fields: Array<string>) => Promise<number>;
} = {
  hset: async (key: string, field: string, value: string): Promise<number> => {
    if (mockRedisState.failNext) {
      mockRedisState.failNext = false;
      throw new Error("Redis write failed");
    }
    const existing: Record<string, string> =
      mockRedisState.hashes.get(key) || {};
    existing[field] = value;
    mockRedisState.hashes.set(key, existing);
    return 1;
  },
  expire: async (key: string, ttl: number): Promise<number> => {
    mockRedisState.expiries.set(key, ttl);
    return 1;
  },
  hlen: async (key: string): Promise<number> => {
    return Object.keys(mockRedisState.hashes.get(key) || {}).length;
  },
  hgetall: async (key: string): Promise<Record<string, string>> => {
    if (mockRedisState.failNext) {
      mockRedisState.failNext = false;
      throw new Error("Redis read failed");
    }
    return { ...(mockRedisState.hashes.get(key) || {}) };
  },
  hdel: async (key: string, ...fields: Array<string>): Promise<number> => {
    const existing: Record<string, string> | undefined =
      mockRedisState.hashes.get(key);
    if (!existing) {
      return 0;
    }
    let deleted: number = 0;
    for (const field of fields) {
      if (field in existing) {
        delete existing[field];
        deleted++;
      }
    }
    return deleted;
  },
};

jest.mock("../../../../Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: () => {
        return mockRedisState.connected ? fakeRedisClient : null;
      },
      isConnected: () => {
        return mockRedisState.connected;
      },
    },
  };
});

jest.mock("../../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

function makeDiagnostics(
  overrides: Partial<ProbeReplicaDiagnostics> = {},
): ProbeReplicaDiagnostics {
  return {
    instanceId: "inst-1",
    hostname: "probe-0",
    reportedVersion: "18.2.1",
    reportedAt: "2026-12-02T12:00:00.000Z",
    uptimeSeconds: 120,
    monitoringWorkers: 10,
    monitorFetchLimit: 50,
    invertedBatching: false,
    monitorSlotsUsed: 5,
    monitorSlotsTotal: 500,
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
    eventLoopMaxDriftMs: 10,
    rssBytes: 100 * 1024 * 1024,
    heapUsedBytes: 50 * 1024 * 1024,
    icmpCapable: true,
    icmpError: null,
    icmpFallbackActive: false,
    playwrightReady: true,
    playwrightError: null,
    devShmFreeBytes: 256 * 1024 * 1024,
    ...overrides,
  };
}

describe("ProbeReplicaDiagnosticsStore", () => {
  const NOW: Date = new Date("2026-12-02T12:00:00.000Z");

  beforeEach(() => {
    mockRedisState.connected = true;
    mockRedisState.hashes.clear();
    mockRedisState.expiries.clear();
    mockRedisState.failNext = false;
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("records replica diagnostics in Valkey with short TTL and reads fresh entries back", async () => {
    const probeId: ObjectID = ObjectID.generate();
    const replicaA: ProbeReplicaDiagnostics = makeDiagnostics({
      instanceId: "inst-b",
      hostname: "probe-b",
      reportedAt: NOW.toISOString(),
    });
    const replicaB: ProbeReplicaDiagnostics = makeDiagnostics({
      instanceId: "inst-a",
      hostname: "probe-a",
      reportedAt: NOW.toISOString(),
    });

    expect(
      await ProbeReplicaDiagnosticsStore.recordReplicaDiagnostics({
        probeId,
        diagnostics: replicaA,
        now: NOW,
      }),
    ).toBe(true);
    expect(
      await ProbeReplicaDiagnosticsStore.recordReplicaDiagnostics({
        probeId,
        diagnostics: replicaB,
        now: NOW,
      }),
    ).toBe(true);

    const key: string = `${PROBE_REPLICA_DIAGNOSTICS_KEY_PREFIX}${probeId.toString()}`;
    expect(mockRedisState.expiries.get(key)).toBe(
      PROBE_REPLICA_DIAGNOSTICS_TTL_SECONDS,
    );

    const read: Array<ProbeReplicaDiagnostics> =
      await ProbeReplicaDiagnosticsStore.getProbeReplicaDiagnostics(
        probeId,
        NOW,
      );

    expect(read).toHaveLength(2);
    // Deterministic sort by hostname.
    expect(read[0]!.hostname).toBe("probe-a");
    expect(read[1]!.hostname).toBe("probe-b");
  });

  test("discards expired replica snapshots on read even if sibling replicas kept the hash alive", async () => {
    const probeId: ObjectID = ObjectID.generate();
    const expiredAt: Date = new Date(
      NOW.getTime() - (PROBE_REPLICA_DIAGNOSTICS_TTL_SECONDS + 30) * 1000,
    );

    // Received, on OneUptime's clock, longer than the TTL ago (#12967).
    await ProbeReplicaDiagnosticsStore.recordReplicaDiagnostics({
      probeId,
      diagnostics: makeDiagnostics({
        instanceId: "old-pod",
        hostname: "probe-old",
        reportedAt: expiredAt.toISOString(),
      }),
      now: expiredAt,
    });
    await ProbeReplicaDiagnosticsStore.recordReplicaDiagnostics({
      probeId,
      diagnostics: makeDiagnostics({
        instanceId: "fresh-pod",
        hostname: "probe-fresh",
        reportedAt: NOW.toISOString(),
      }),
      now: NOW,
    });

    const read: Array<ProbeReplicaDiagnostics> =
      await ProbeReplicaDiagnosticsStore.getProbeReplicaDiagnostics(
        probeId,
        NOW,
      );

    expect(
      read.map((r: ProbeReplicaDiagnostics) => {
        return r.instanceId;
      }),
    ).toEqual(["fresh-pod"]);
  });

  test("keeps a snapshot by when OneUptime received it, not by the time a slow probe clock stamped on it (#12967)", async () => {
    const probeId: ObjectID = ObjectID.generate();
    const tenMinutesBehind: Date = new Date(NOW.getTime() - 10 * 60 * 1000);

    await ProbeReplicaDiagnosticsStore.recordReplicaDiagnostics({
      probeId,
      diagnostics: makeDiagnostics({
        instanceId: "slow-clock",
        reportedAt: tenMinutesBehind.toISOString(),
      }),
      now: NOW,
    });

    const read: Array<ProbeReplicaDiagnostics> =
      await ProbeReplicaDiagnosticsStore.getProbeReplicaDiagnostics(
        probeId,
        new Date(NOW.getTime() + 60 * 1000),
      );

    expect(read).toHaveLength(1);
    expect(read[0]!.reportedAt).toBe(tenMinutesBehind.toISOString());
    expect(read[0]!.receivedAt).toBe(NOW.toISOString());
    expect(read[0]!.clockSkewMs).toBe(10 * 60 * 1000);
  });

  test("reads a snapshot kept before receivedAt was, by its reportedAt", async () => {
    const probeId: ObjectID = ObjectID.generate();
    const key: string = ProbeReplicaDiagnosticsStore.keyFor(probeId);

    mockRedisState.hashes.set(key, {
      "kept-before": JSON.stringify(
        makeDiagnostics({
          instanceId: "kept-before",
          reportedAt: new Date(NOW.getTime() - 60 * 1000).toISOString(),
        }),
      ),
      "kept-long-before": JSON.stringify(
        makeDiagnostics({
          instanceId: "kept-long-before",
          reportedAt: new Date(NOW.getTime() - 10 * 60 * 1000).toISOString(),
        }),
      ),
    });

    const read: Array<ProbeReplicaDiagnostics> =
      await ProbeReplicaDiagnosticsStore.getProbeReplicaDiagnostics(
        probeId,
        NOW,
      );

    expect(
      read.map((r: ProbeReplicaDiagnostics) => {
        return r.instanceId;
      }),
    ).toEqual(["kept-before"]);
    expect(read[0]!.clockSkewMs).toBeUndefined();
  });

  test("enforces MAX_REPLICAS_PER_PROBE by pruning oldest entries when exceeded", async () => {
    const probeId: ObjectID = ObjectID.generate();
    const key: string = ProbeReplicaDiagnosticsStore.keyFor(probeId);
    const seed: Record<string, string> = {};

    for (
      let i: number = 0;
      i < PROBE_REPLICA_DIAGNOSTICS_MAX_REPLICAS_PER_PROBE;
      i++
    ) {
      const id: string = `replica-${String(i).padStart(3, "0")}`;
      const reportedAt: string = new Date(
        NOW.getTime() -
          (PROBE_REPLICA_DIAGNOSTICS_MAX_REPLICAS_PER_PROBE - i) * 1000,
      ).toISOString();
      seed[id] = JSON.stringify(
        makeDiagnostics({
          instanceId: id,
          hostname: id,
          reportedAt,
        }),
      );
    }
    mockRedisState.hashes.set(key, seed);

    // Writing one more replica exceeds the cap and must evict the oldest entry (replica-000).
    const recorded: boolean =
      await ProbeReplicaDiagnosticsStore.recordReplicaDiagnostics({
        probeId,
        diagnostics: makeDiagnostics({
          instanceId: "replica-newest",
          hostname: "replica-newest",
          reportedAt: NOW.toISOString(),
        }),
        now: NOW,
      });

    expect(recorded).toBe(true);
    const storedHash: Record<string, string> = mockRedisState.hashes.get(key)!;
    expect(Object.keys(storedHash)).toHaveLength(
      PROBE_REPLICA_DIAGNOSTICS_MAX_REPLICAS_PER_PROBE,
    );
    expect(storedHash["replica-000"]).toBeUndefined();
    expect(storedHash["replica-newest"]).toBeDefined();
  });

  test("aggregates fleet summaries across multiple probes for Admin Health Doctor", async () => {
    const probe1: ObjectID = ObjectID.generate();
    const probe2: ObjectID = ObjectID.generate();

    await ProbeReplicaDiagnosticsStore.recordReplicaDiagnostics({
      probeId: probe1,
      diagnostics: makeDiagnostics({
        instanceId: "p1-r1",
        hostname: "us-east-0",
        reportedAt: NOW.toISOString(),
      }),
      now: NOW,
    });
    await ProbeReplicaDiagnosticsStore.recordReplicaDiagnostics({
      probeId: probe2,
      diagnostics: makeDiagnostics({
        instanceId: "p2-r1",
        hostname: "eu-west-0",
        reportedAt: NOW.toISOString(),
        icmpCapable: false,
        icmpError: "Operation not permitted",
        icmpFallbackActive: true,
        monitoringWorkers: 20,
        monitorFetchLimit: 5,
        invertedBatching: true,
      }),
      now: NOW,
    });

    const fleet: ProbeFleetDiagnosticsSummary =
      await ProbeReplicaDiagnosticsStore.getFleetReplicaDiagnostics(
        [
          { id: probe1, name: "US East" },
          { id: probe2, name: "EU West" },
        ],
        NOW,
      );

    expect(fleet.totalReplicaCount).toBe(2);
    expect(fleet.unhealthyReplicaCount).toBe(1);
    expect(fleet.issueCountsByKind).toEqual({
      [ProbeReplicaIssueKind.InvertedBatching]: 1,
      [ProbeReplicaIssueKind.IcmpUnavailable]: 1,
    });
    expect(fleet.probes).toHaveLength(2);
    expect(fleet.probes[0]!.probeName).toBe("US East");
    expect(fleet.probes[0]!.evaluation.healthyReplicaCount).toBe(1);
    expect(fleet.probes[1]!.probeName).toBe("EU West");
    expect(fleet.probes[1]!.evaluation.unhealthyReplicaCount).toBe(1);
  });

  test("rejects malformed payloads and fails open when Redis is disconnected or throws", async () => {
    const probeId: ObjectID = ObjectID.generate();

    expect(
      await ProbeReplicaDiagnosticsStore.recordReplicaDiagnostics({
        probeId,
        diagnostics: { hostname: "missing-instance-id" },
      }),
    ).toBe(false);

    mockRedisState.connected = false;
    expect(
      await ProbeReplicaDiagnosticsStore.recordReplicaDiagnostics({
        probeId,
        diagnostics: makeDiagnostics(),
      }),
    ).toBe(false);
    expect(
      await ProbeReplicaDiagnosticsStore.getProbeReplicaDiagnostics(probeId),
    ).toEqual([]);

    mockRedisState.connected = true;
    mockRedisState.failNext = true;
    expect(
      await ProbeReplicaDiagnosticsStore.recordReplicaDiagnostics({
        probeId,
        diagnostics: makeDiagnostics(),
      }),
    ).toBe(false);

    mockRedisState.failNext = true;
    expect(
      await ProbeReplicaDiagnosticsStore.getProbeReplicaDiagnostics(probeId),
    ).toEqual([]);
  });
});
