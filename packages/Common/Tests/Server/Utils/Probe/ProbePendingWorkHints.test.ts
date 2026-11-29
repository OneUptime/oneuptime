import ProbePendingWorkHints, {
  PROBE_PENDING_WORK_KEY_PREFIX,
  PROBE_PENDING_WORK_TTL_SECONDS,
} from "../../../../Server/Utils/Probe/ProbePendingWorkHints";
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
  hset: (key: string, field: string, value: string) => Promise<number>;
  expire: (key: string, ttl: number) => Promise<number>;
  hgetall: (key: string) => Promise<Record<string, string>>;
} = {
  hset: async (key: string, field: string, value: string): Promise<number> => {
    mockRedisState.hsetCalls++;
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
});
