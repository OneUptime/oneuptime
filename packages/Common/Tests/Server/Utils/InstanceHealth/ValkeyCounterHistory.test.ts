import Redis from "../../../../Server/Infrastructure/Redis";
import JobDataRedis from "../../../../Server/Infrastructure/JobDataRedis";
import {
  addValkeyCounterWindow,
  readValkeyCounterWindow,
  ValkeyInfoReading,
  ValkeyInstance,
  VALKEY_COUNTER_HISTORY_KEY,
  VALKEY_COUNTER_HISTORY_TTL_SECONDS,
} from "../../../../Server/Utils/InstanceHealth/ValkeyCounterHistory";
import {
  buildRedisInfoSnapshot,
  getQueueRedisInfoSnapshot,
  getRedisInfoSnapshot,
  parseRedisInfo,
  RedisInfoSnapshot,
} from "../../../../Server/Utils/InstanceHealth/RedisHealth";
import {
  ValkeyCounterHistory,
  ValkeyCounterWindow,
} from "../../../../Types/InstanceHealth/ValkeyCounters";
import { afterEach, describe, expect, test } from "@jest/globals";

/*
 * The readings of its counters each Valkey keeps for OneUptime Health
 * (#12769): read, added to and written back in the Valkey they describe,
 * under a key of their own, never the Enterprise check's.
 */

const DAY: number = 24 * 60 * 60;

const info: (data: {
  uptime: number;
  evicted: number;
  rejected?: number;
  runId?: string;
}) => string = (data: {
  uptime: number;
  evicted: number;
  rejected?: number;
  runId?: string;
}): string => {
  return [
    "# Server",
    `run_id:${data.runId || "run-1"}`,
    `uptime_in_seconds:${data.uptime}`,
    "# Memory",
    "used_memory:100",
    "maxmemory:1000",
    "maxmemory_policy:noeviction",
    "# Stats",
    `evicted_keys:${data.evicted}`,
    `rejected_connections:${data.rejected || 0}`,
  ].join("\r\n");
};

const snapshotOf: (text: string) => RedisInfoSnapshot = (
  text: string,
): RedisInfoSnapshot => {
  return buildRedisInfoSnapshot({
    info: parseRedisInfo(text),
    maxClients: 100,
  });
};

// A Valkey that keeps what is written to it.
interface FakeValkey {
  stored: Map<string, string>;
  info: jest.Mock;
  call: jest.Mock;
  get: jest.Mock;
  set: jest.Mock;
  expire: jest.Mock;
  status: string;
}

const fakeValkey: (infoText: string) => FakeValkey = (
  infoText: string,
): FakeValkey => {
  const stored: Map<string, string> = new Map<string, string>();

  return {
    stored,
    status: "ready",
    info: jest.fn().mockResolvedValue(infoText),
    call: jest.fn().mockResolvedValue(["maxclients", "100"]),
    get: jest.fn(async (key: string) => {
      return stored.get(key) ?? null;
    }),
    set: jest.fn(async (key: string, value: string) => {
      stored.set(key, value);
      return "OK";
    }),
    expire: jest.fn().mockResolvedValue(1),
  };
};

const storedHistory: (valkey: FakeValkey) => ValkeyCounterHistory = (
  valkey: FakeValkey,
): ValkeyCounterHistory => {
  return JSON.parse(valkey.stored.get(VALKEY_COUNTER_HISTORY_KEY)!);
};

describe("ValkeyCounterHistory", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("its key is its own, and outlives the window it keeps", () => {
    expect(VALKEY_COUNTER_HISTORY_KEY).toBe(
      "oneuptime-health:valkey-counter-readings",
    );
    expect(VALKEY_COUNTER_HISTORY_TTL_SECONDS).toBe(60 * 60);
  });

  test("the first reading is kept, with nothing to measure from", async () => {
    const valkey: FakeValkey = fakeValkey("");
    const snapshot: RedisInfoSnapshot = snapshotOf(
      info({ uptime: DAY, evicted: 40 }),
    );

    expect(await readValkeyCounterWindow(valkey as never, snapshot)).toBe(null);
    expect(valkey.set).toHaveBeenCalledWith(
      VALKEY_COUNTER_HISTORY_KEY,
      expect.any(String),
      "EX",
      VALKEY_COUNTER_HISTORY_TTL_SECONDS,
    );
    expect(storedHistory(valkey)).toEqual({
      runId: "run-1",
      readings: [
        { uptimeInSeconds: DAY, evictedKeys: 40, rejectedConnections: 0 },
      ],
    });
  });

  test("a later reading says what the counters grew by since, and is kept", async () => {
    const valkey: FakeValkey = fakeValkey("");

    await readValkeyCounterWindow(
      valkey as never,
      snapshotOf(info({ uptime: DAY, evicted: 40, rejected: 2 })),
    );

    const window: ValkeyCounterWindow | null = await readValkeyCounterWindow(
      valkey as never,
      snapshotOf(info({ uptime: DAY + 300, evicted: 1280, rejected: 2 })),
    );

    expect(window).toEqual({
      seconds: 300,
      evictedKeys: 1240,
      rejectedConnections: 0,
    });
    expect(storedHistory(valkey).readings).toHaveLength(2);
  });

  test("a reading within a minute of the last only keeps the readings alive", async () => {
    const valkey: FakeValkey = fakeValkey("");

    await readValkeyCounterWindow(
      valkey as never,
      snapshotOf(info({ uptime: DAY, evicted: 0 })),
    );
    valkey.set.mockClear();

    await readValkeyCounterWindow(
      valkey as never,
      snapshotOf(info({ uptime: DAY + 10, evicted: 0 })),
    );

    expect(valkey.set).not.toHaveBeenCalled();
    expect(valkey.expire).toHaveBeenCalledWith(
      VALKEY_COUNTER_HISTORY_KEY,
      VALKEY_COUNTER_HISTORY_TTL_SECONDS,
    );
  });

  test("a full Valkey that refuses the write still keeps the readings there alive", async () => {
    const valkey: FakeValkey = fakeValkey("");

    await readValkeyCounterWindow(
      valkey as never,
      snapshotOf(info({ uptime: DAY, evicted: 0 })),
    );
    valkey.set.mockRejectedValue(
      new Error("OOM command not allowed when used memory > 'maxmemory'."),
    );

    expect(
      await readValkeyCounterWindow(
        valkey as never,
        snapshotOf(info({ uptime: DAY + 120, evicted: 3 })),
      ),
    ).toEqual({ seconds: 120, evictedKeys: 3, rejectedConnections: 0 });
    expect(valkey.expire).toHaveBeenCalledWith(
      VALKEY_COUNTER_HISTORY_KEY,
      VALKEY_COUNTER_HISTORY_TTL_SECONDS,
    );
  });

  test("readings that cannot be read are no window, never a window of nothing", async () => {
    const valkey: FakeValkey = fakeValkey("");
    valkey.get.mockRejectedValue(new Error("Connection is closed."));

    expect(
      await readValkeyCounterWindow(
        valkey as never,
        snapshotOf(info({ uptime: DAY, evicted: 3 })),
      ),
    ).toBe(null);
  });

  test("no client, or an INFO with no uptime, reads nothing and writes nothing", async () => {
    const valkey: FakeValkey = fakeValkey("");

    expect(
      await readValkeyCounterWindow(
        null,
        snapshotOf(info({ uptime: DAY, evicted: 3 })),
      ),
    ).toBe(null);
    expect(
      await readValkeyCounterWindow(
        valkey as never,
        snapshotOf("evicted_keys:3"),
      ),
    ).toBe(null);
    expect(valkey.get).not.toHaveBeenCalled();
    expect(valkey.set).not.toHaveBeenCalled();
  });

  test("the primary Valkey keeps its readings, through the client its INFO is read with", async () => {
    const valkey: FakeValkey = fakeValkey(info({ uptime: DAY, evicted: 7 }));
    jest.spyOn(Redis, "getClient").mockReturnValue(valkey as never);
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);

    const reading: ValkeyInfoReading | null = await addValkeyCounterWindow(
      await getRedisInfoSnapshot(),
      ValkeyInstance.Primary,
    );

    expect(reading?.evictedKeys).toBe(7);
    expect(reading?.runId).toBe("run-1");
    expect(reading?.counterWindow).toBe(null);
    expect(valkey.stored.has(VALKEY_COUNTER_HISTORY_KEY)).toBe(true);
  });

  test("no snapshot: nothing", async () => {
    expect(await addValkeyCounterWindow(null, ValkeyInstance.Primary)).toBe(
      null,
    );
  });

  test("the primary Valkey not connected: its snapshot keeps no readings", async () => {
    const valkey: FakeValkey = fakeValkey("");
    jest.spyOn(Redis, "getClient").mockReturnValue(valkey as never);
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    const reading: ValkeyInfoReading | null = await addValkeyCounterWindow(
      snapshotOf(info({ uptime: DAY, evicted: 7 })),
      ValkeyInstance.Primary,
    );

    expect(reading?.evictedKeys).toBe(7);
    expect(reading?.counterWindow).toBe(null);
    expect(valkey.get).not.toHaveBeenCalled();
  });

  test("a separate queue Valkey keeps its own readings, through the job-data client", async () => {
    const primary: FakeValkey = fakeValkey(info({ uptime: DAY, evicted: 0 }));
    const queue: FakeValkey = fakeValkey(
      info({ uptime: 600, evicted: 3, runId: "queue-run" }),
    );
    jest.spyOn(Redis, "getClient").mockReturnValue(primary as never);
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest.spyOn(Redis, "isQueueValkeySeparate").mockReturnValue(true);
    jest
      .spyOn(JobDataRedis, "getConnectedClient")
      .mockReturnValue(queue as never);

    const reading: ValkeyInfoReading | null = await addValkeyCounterWindow(
      await getQueueRedisInfoSnapshot(),
      ValkeyInstance.Queue,
    );

    expect(reading?.runId).toBe("queue-run");
    expect(storedHistory(queue).runId).toBe("queue-run");
    expect(primary.stored.size).toBe(0);
  });

  test("the queues on the primary Valkey: a queue snapshot keeps no readings", async () => {
    const valkey: FakeValkey = fakeValkey("");
    jest.spyOn(Redis, "getClient").mockReturnValue(valkey as never);
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest.spyOn(Redis, "isQueueValkeySeparate").mockReturnValue(false);

    expect(
      (
        await addValkeyCounterWindow(
          snapshotOf(info({ uptime: DAY, evicted: 7 })),
          ValkeyInstance.Queue,
        )
      )?.counterWindow,
    ).toBe(null);
    expect(valkey.get).not.toHaveBeenCalled();
  });
});
