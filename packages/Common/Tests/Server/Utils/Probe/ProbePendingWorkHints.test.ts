import ProbePendingWorkHints, {
  PROBE_PENDING_WORK_KEY_PREFIX,
  PROBE_PENDING_WORK_TTL_SECONDS,
} from "../../../../Server/Utils/Probe/ProbePendingWorkHints";
import {
  MARKED_AT_FIELD_SUFFIX,
  MARK_PENDING_MARGIN_MS,
  ProbePendingWork,
} from "../../../../Server/Utils/Probe/ProbePendingWorkState";
import ProbePendingWorkUtil, {
  PROBE_PENDING_WORK_FIELD,
  ProbePendingWorkFeature,
  ProbePendingWorkFlags,
} from "../../../../Types/Probe/ProbePendingWork";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

const mockRedisState: {
  connected: boolean;
  hashes: Map<string, Record<string, string>>;
  expiries: Map<string, number>;
  hgetallCalls: number;
  hsetCalls: number;
  failNext: boolean;
} = {
  connected: true,
  hashes: new Map(),
  expiries: new Map(),
  hgetallCalls: 0,
  hsetCalls: 0,
  failNext: false,
};

const fakeRedisClient: {
  hset: (key: string, ...fieldsAndValues: Array<string>) => Promise<number>;
  expire: (key: string, ttl: number) => Promise<number>;
  hgetall: (key: string) => Promise<Record<string, string>>;
} = {
  hset: async (
    key: string,
    ...fieldsAndValues: Array<string>
  ): Promise<number> => {
    mockRedisState.hsetCalls++;
    if (mockRedisState.failNext) {
      mockRedisState.failNext = false;
      throw new Error("Redis write failed");
    }
    const existing: Record<string, string> =
      mockRedisState.hashes.get(key) || {};
    for (let i: number = 0; i < fieldsAndValues.length; i += 2) {
      existing[fieldsAndValues[i]!] = fieldsAndValues[i + 1]!;
    }
    mockRedisState.hashes.set(key, existing);
    return fieldsAndValues.length / 2;
  },
  expire: async (key: string, ttl: number): Promise<number> => {
    mockRedisState.expiries.set(key, ttl);
    return 1;
  },
  hgetall: async (key: string): Promise<Record<string, string>> => {
    mockRedisState.hgetallCalls++;
    if (mockRedisState.failNext) {
      mockRedisState.failNext = false;
      throw new Error("Redis read failed");
    }
    return { ...(mockRedisState.hashes.get(key) || {}) };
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

describe("ProbePendingWorkUtil", () => {
  test("extracts valid boolean feature hints and ignores unknown or malformed fields", () => {
    expect(ProbePendingWorkUtil.extractFromAliveResponse({})).toBeNull();
    expect(ProbePendingWorkUtil.extractFromAliveResponse(null)).toBeNull();
    expect(
      ProbePendingWorkUtil.extractFromAliveResponse({
        [PROBE_PENDING_WORK_FIELD]: {
          vmware: false,
          monitorTests: true,
          unknownFeature: true,
          xcpNg: "not-a-bool",
        },
      }),
    ).toEqual({
      [ProbePendingWorkFeature.VMware]: false,
      [ProbePendingWorkFeature.MonitorTests]: true,
    });
  });
});

describe("ProbePendingWorkHints", () => {
  const probeId: ObjectID = ObjectID.generate();

  beforeEach(() => {
    ProbePendingWorkHints.clearLocalCache();
    mockRedisState.connected = true;
    mockRedisState.hashes.clear();
    mockRedisState.expiries.clear();
    mockRedisState.hgetallCalls = 0;
    mockRedisState.hsetCalls = 0;
    mockRedisState.failNext = false;
  });

  afterEach(() => {
    jest.restoreAllMocks();
    ProbePendingWorkHints.clearLocalCache();
  });

  test("records poll outcomes in Redis with TTL and reads them back with L1 caching", async () => {
    await ProbePendingWorkHints.recordPollOutcome(
      probeId,
      ProbePendingWorkFeature.VMware,
      false,
    );
    await ProbePendingWorkHints.markPending(
      probeId,
      ProbePendingWorkFeature.MonitorTests,
    );

    const redisKey: string = `${PROBE_PENDING_WORK_KEY_PREFIX}${probeId.toString()}`;
    expect(mockRedisState.expiries.get(redisKey)).toBe(
      PROBE_PENDING_WORK_TTL_SECONDS,
    );

    const first: ProbePendingWorkFlags | null =
      await ProbePendingWorkHints.getHintsForProbe(probeId);
    expect(first).toEqual({
      [ProbePendingWorkFeature.VMware]: false,
      [ProbePendingWorkFeature.MonitorTests]: true,
    });
    expect(mockRedisState.hgetallCalls).toBe(1);

    // Second call within 5s hits L1 cache with zero Redis round trips.
    const second: ProbePendingWorkFlags | null =
      await ProbePendingWorkHints.getHintsForProbe(probeId);
    expect(second).toEqual(first);
    expect(mockRedisState.hgetallCalls).toBe(1);
  });

  test("fails open returning null when Redis is disconnected, empty, or errors", async () => {
    // Empty probe -> null.
    expect(await ProbePendingWorkHints.getHintsForProbe(probeId)).toBeNull();

    // Disconnected Redis -> null without throwing.
    ProbePendingWorkHints.clearLocalCache();
    mockRedisState.connected = false;
    expect(await ProbePendingWorkHints.getHintsForProbe(probeId)).toBeNull();

    // Redis read error -> null without throwing.
    mockRedisState.connected = true;
    mockRedisState.failNext = true;
    expect(await ProbePendingWorkHints.getHintsForProbe(probeId)).toBeNull();
  });

  test("an empty poll records when the probe's next work comes due (#12300)", async () => {
    const pollStartedAt: Date = new Date("2026-12-03T10:00:00.000Z");
    const nextDueAt: Date = new Date("2026-12-03T10:02:00.000Z");
    let reads: number = 0;

    await ProbePendingWorkHints.recordEmptyPoll({
      probeId,
      feature: ProbePendingWorkFeature.VMware,
      pollStartedAt,
      readNextDueAt: async (): Promise<Date | null> => {
        reads++;
        return nextDueAt;
      },
    });

    expect(reads).toBe(1);

    const pendingWork: ProbePendingWork | null =
      await ProbePendingWorkHints.getPendingWorkForProbe(probeId);

    expect(pendingWork).toEqual({
      flags: { [ProbePendingWorkFeature.VMware]: false },
      dueAtMs: { [ProbePendingWorkFeature.VMware]: nextDueAt.getTime() },
    });
    expect(await ProbePendingWorkHints.getHintsForProbe(probeId)).toEqual({
      [ProbePendingWorkFeature.VMware]: false,
    });
  });

  test("an empty poll whose due-time read fails records no due time, and never throws", async () => {
    await ProbePendingWorkHints.recordEmptyPoll({
      probeId,
      feature: ProbePendingWorkFeature.NetworkDevices,
      pollStartedAt: new Date(),
      readNextDueAt: async (): Promise<Date | null> => {
        throw new Error("the read failed");
      },
    });

    expect(await ProbePendingWorkHints.getPendingWorkForProbe(probeId)).toEqual(
      {
        flags: { [ProbePendingWorkFeature.NetworkDevices]: false },
        dueAtMs: {},
      },
    );
  });

  test("an empty poll that lands after a later poll found work does not hide it", async () => {
    const earlier: Date = new Date("2026-12-03T10:00:00.000Z");
    const later: Date = new Date("2026-12-03T10:00:10.000Z");

    await ProbePendingWorkHints.recordPollOutcome(
      probeId,
      ProbePendingWorkFeature.XcpNg,
      true,
      { pollStartedAt: later },
    );
    await ProbePendingWorkHints.recordEmptyPoll({
      probeId,
      feature: ProbePendingWorkFeature.XcpNg,
      pollStartedAt: earlier,
      readNextDueAt: async (): Promise<Date | null> => {
        return new Date("2026-12-03T10:05:00.000Z");
      },
    });

    expect(await ProbePendingWorkHints.getHintsForProbe(probeId)).toEqual({
      [ProbePendingWorkFeature.XcpNg]: true,
    });
  });

  test("a write is read back at once on the pod that made it", async () => {
    await ProbePendingWorkHints.recordPollOutcome(
      probeId,
      ProbePendingWorkFeature.VMware,
      true,
    );
    expect(await ProbePendingWorkHints.getHintsForProbe(probeId)).toEqual({
      [ProbePendingWorkFeature.VMware]: true,
    });

    await ProbePendingWorkHints.recordPollOutcome(
      probeId,
      ProbePendingWorkFeature.VMware,
      false,
      { pollStartedAt: new Date(Date.now() + 1000) },
    );
    expect(await ProbePendingWorkHints.getHintsForProbe(probeId)).toEqual({
      [ProbePendingWorkFeature.VMware]: false,
    });
    expect(mockRedisState.hgetallCalls).toBe(2);
  });

  /*
   * Work created for a probe - a Test Monitor, a connection test, a device
   * added - marked pending from its create path (#12300).
   */
  test("work marked pending survives an empty poll that started before it, wherever that write lands", async () => {
    const before: number = Date.now();

    await ProbePendingWorkHints.markPending(
      probeId,
      ProbePendingWorkFeature.MonitorTests,
    );

    const redisKey: string = `${PROBE_PENDING_WORK_KEY_PREFIX}${probeId.toString()}`;
    const markedAt: number = Number(
      mockRedisState.hashes.get(redisKey)![
        `${ProbePendingWorkFeature.MonitorTests}${MARKED_AT_FIELD_SUFFIX}`
      ],
    );
    expect(markedAt).toBeGreaterThanOrEqual(before + MARK_PENDING_MARGIN_MS);
    expect(markedAt).toBeLessThanOrEqual(Date.now() + MARK_PENDING_MARGIN_MS);
    expect(mockRedisState.expiries.get(redisKey)).toBe(
      PROBE_PENDING_WORK_TTL_SECONDS,
    );

    // A poll whose claim ran before the test was saved lands its "nothing" now.
    await ProbePendingWorkHints.recordPollOutcome(
      probeId,
      ProbePendingWorkFeature.MonitorTests,
      false,
      { pollStartedAt: new Date(before - 1000) },
    );
    expect(await ProbePendingWorkHints.getHintsForProbe(probeId)).toEqual({
      [ProbePendingWorkFeature.MonitorTests]: true,
    });

    // A poll that started after the mark saw the test: its "nothing" clears it.
    await ProbePendingWorkHints.recordPollOutcome(
      probeId,
      ProbePendingWorkFeature.MonitorTests,
      false,
      { pollStartedAt: new Date(markedAt + 1) },
    );
    expect(await ProbePendingWorkHints.getHintsForProbe(probeId)).toEqual({
      [ProbePendingWorkFeature.MonitorTests]: false,
    });
  });

  test("marked without waiting: only work that names a probe, and a failed write is no failure", async () => {
    const markSpy: SpyInstance<typeof ProbePendingWorkHints.markPending> =
      jest.spyOn(ProbePendingWorkHints, "markPending");

    ProbePendingWorkHints.markPendingWithoutWaiting(
      undefined,
      ProbePendingWorkFeature.PacketCaptures,
    );
    ProbePendingWorkHints.markPendingWithoutWaiting(
      null,
      ProbePendingWorkFeature.PacketCaptures,
    );
    expect(markSpy).not.toHaveBeenCalled();

    mockRedisState.failNext = true;
    expect(() => {
      ProbePendingWorkHints.markPendingWithoutWaiting(
        probeId,
        ProbePendingWorkFeature.PacketCaptures,
      );
    }).not.toThrow();
    expect(markSpy).toHaveBeenCalledWith(
      probeId,
      ProbePendingWorkFeature.PacketCaptures,
    );

    // Let the failed write settle: nothing was recorded, nothing thrown.
    await markSpy.mock.results[0]!.value;
    expect(await ProbePendingWorkHints.getHintsForProbe(probeId)).toBeNull();
  });

  test("a fresh read goes to Redis, past this pod's copy: work marked on another pod is seen at once", async () => {
    await ProbePendingWorkHints.recordPollOutcome(
      probeId,
      ProbePendingWorkFeature.VMware,
      false,
    );
    expect(await ProbePendingWorkHints.getHintsForProbe(probeId)).toEqual({
      [ProbePendingWorkFeature.VMware]: false,
    });
    expect(mockRedisState.hgetallCalls).toBe(1);

    // Another pod marks a connection test: this pod's copy does not know.
    const redisKey: string = `${PROBE_PENDING_WORK_KEY_PREFIX}${probeId.toString()}`;
    mockRedisState.hashes.get(redisKey)![
      `${ProbePendingWorkFeature.VMware}${MARKED_AT_FIELD_SUFFIX}`
    ] = String(Date.now() + MARK_PENDING_MARGIN_MS);

    expect(await ProbePendingWorkHints.getHintsForProbe(probeId)).toEqual({
      [ProbePendingWorkFeature.VMware]: false,
    });
    expect(mockRedisState.hgetallCalls).toBe(1);

    expect(
      (
        await ProbePendingWorkHints.getPendingWorkForProbe(probeId, {
          fresh: true,
        })
      )?.flags,
    ).toEqual({ [ProbePendingWorkFeature.VMware]: true });
    expect(mockRedisState.hgetallCalls).toBe(2);

    // And the copy is the fresh answer now.
    expect(await ProbePendingWorkHints.getHintsForProbe(probeId)).toEqual({
      [ProbePendingWorkFeature.VMware]: true,
    });
    expect(mockRedisState.hgetallCalls).toBe(2);
  });
});
