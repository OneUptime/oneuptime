import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Queue, {
  QueueName,
  QueueStats,
} from "Common/Server/Infrastructure/Queue";
import Redis from "Common/Server/Infrastructure/Redis";
import logger from "Common/Server/Utils/Logger";
import * as CoreRedisHealth from "Common/Server/Utils/InstanceHealth/RedisHealth";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import {
  getQueueDiagnostics,
  getQueueRedisStats,
  getQueueStats,
  SUPPORT_QUEUE_NAMES,
} from "../../API/AdminHealthProbes";
import {
  getRedactedConfig,
  SUPPORT_CONFIG_ALLOW_LIST,
} from "../../API/AdminHealth";

describe("AdminHealthProbes — all 13 BullMQ queues & split Queue Valkey (#12024)", () => {
  beforeEach(() => {
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("SUPPORT_QUEUE_NAMES monitors every QueueName enum member (all 13 queues)", () => {
    expect(SUPPORT_QUEUE_NAMES).toHaveLength(13);
    expect([...SUPPORT_QUEUE_NAMES].sort()).toEqual(
      Object.values(QueueName).sort(),
    );
  });

  test("getQueueStats reports all 13 queues with separated delayed and scheduled counts", async () => {
    jest
      .spyOn(Queue, "getQueueStats")
      .mockImplementation(async (queueName: QueueName): Promise<QueueStats> => {
        const scheduled: number =
          queueName === QueueName.Worker
            ? 127
            : queueName === QueueName.WorkerCritical
              ? 12
              : 0;
        const delayed: number = queueName === QueueName.Workflow ? 11 : 1;
        return {
          waiting: 2,
          active: 1,
          completed: 5,
          failed: 0,
          delayed,
          scheduled,
          repeatable: scheduled,
          total: 8 + delayed + scheduled,
        };
      });

    const stats: JSONArray = await getQueueStats();

    expect(stats).toHaveLength(13);
    expect(
      stats.map((row: unknown) => {
        return (row as JSONObject)["name"];
      }),
    ).toEqual(SUPPORT_QUEUE_NAMES);

    const workerRow: JSONObject | undefined = stats.find((row: unknown) => {
      return (row as JSONObject)["name"] === QueueName.Worker;
    }) as JSONObject | undefined;
    expect(workerRow).toEqual({
      name: QueueName.Worker,
      waiting: 2,
      active: 1,
      completed: 5,
      failed: 0,
      delayed: 1,
      scheduled: 127,
      repeatable: 127,
      total: 136,
      error: false,
    });

    const criticalRow: JSONObject | undefined = stats.find((row: unknown) => {
      return (row as JSONObject)["name"] === QueueName.WorkerCritical;
    }) as JSONObject | undefined;
    expect(criticalRow?.["scheduled"]).toBe(12);
    expect(criticalRow?.["repeatable"]).toBe(12);
    expect(criticalRow?.["delayed"]).toBe(1);
  });

  test("getQueueDiagnostics reports all 13 queues with separated delayed and scheduled counts", async () => {
    jest.spyOn(Queue, "getQueueStats").mockResolvedValue({
      waiting: 1,
      active: 0,
      completed: 0,
      failed: 0,
      delayed: 1,
      scheduled: 14,
      repeatable: 14,
      total: 16,
    });
    jest.spyOn(Queue, "getFailedJobsWithDetails").mockResolvedValue([]);

    const diagnostics: JSONArray = await getQueueDiagnostics();

    expect(diagnostics).toHaveLength(13);
    expect(
      diagnostics.every((row: unknown) => {
        const entry: JSONObject = row as JSONObject;
        return (
          entry["delayed"] === 1 &&
          entry["scheduled"] === 14 &&
          entry["repeatable"] === 14
        );
      }),
    ).toBe(true);
  });

  test("getQueueRedisStats returns null when queues share the primary Valkey", async () => {
    jest.spyOn(Redis, "isQueueValkeySeparate").mockReturnValue(false);
    const snapshotSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      CoreRedisHealth,
      "getQueueRedisInfoSnapshot",
    );

    await expect(getQueueRedisStats()).resolves.toBeNull();
    expect(snapshotSpy).not.toHaveBeenCalled();
  });

  test("getQueueRedisStats returns full INFO stats when Queue Valkey is separate", async () => {
    jest.spyOn(Redis, "isQueueValkeySeparate").mockReturnValue(true);
    jest.spyOn(CoreRedisHealth, "getQueueRedisInfoSnapshot").mockResolvedValue({
      usedMemoryInBytes: 512_000,
      maxMemoryInBytes: 1_024_000,
      maxMemoryPolicy: "noeviction",
      memoryUtilizationPercent: 50,
      connectedClients: 24,
      maxClients: 10_000,
      clientUtilizationPercent: 0.24,
      blockedClients: 11,
      evictedKeys: 0,
      rejectedConnections: 0,
      rdbLastBgsaveStatus: "ok",
      isAofEnabled: true,
      aofLastWriteStatus: "ok",
      aofLastBgrewriteStatus: "ok",
      uptimeInSeconds: 3600,
    });

    await expect(getQueueRedisStats()).resolves.toEqual({
      separate: true,
      connected: true,
      usedMemoryInBytes: 512_000,
      maxMemoryInBytes: 1_024_000,
      maxMemoryPolicy: "noeviction",
      connectedClients: 24,
      maxClients: 10_000,
      blockedClients: 11,
      evictedKeys: 0,
      rejectedConnections: 0,
      rdbLastBgsaveStatus: "ok",
      aofEnabled: true,
      aofLastWriteStatus: "ok",
      aofLastBgrewriteStatus: "ok",
    });
  });

  test("getQueueRedisStats returns separate disconnected payload when Queue Valkey is unreachable", async () => {
    jest.spyOn(Redis, "isQueueValkeySeparate").mockReturnValue(true);
    jest
      .spyOn(CoreRedisHealth, "getQueueRedisInfoSnapshot")
      .mockResolvedValue(null);

    await expect(getQueueRedisStats()).resolves.toMatchObject({
      separate: true,
      connected: false,
      usedMemoryInBytes: null,
    });
  });

  test("support bundle redacted config exposes non-secret VALKEY_QUEUE_* settings and never secrets", () => {
    const saved: Record<string, string | undefined> = {
      VALKEY_QUEUE_HOST: process.env["VALKEY_QUEUE_HOST"],
      VALKEY_QUEUE_PORT: process.env["VALKEY_QUEUE_PORT"],
      VALKEY_QUEUE_DB: process.env["VALKEY_QUEUE_DB"],
      VALKEY_QUEUE_PASSWORD: process.env["VALKEY_QUEUE_PASSWORD"],
      VALKEY_QUEUE_SENTINEL_PASSWORD:
        process.env["VALKEY_QUEUE_SENTINEL_PASSWORD"],
    };

    try {
      process.env["VALKEY_QUEUE_HOST"] = "queue-valkey.internal";
      process.env["VALKEY_QUEUE_PORT"] = "6380";
      process.env["VALKEY_QUEUE_DB"] = "1";
      process.env["VALKEY_QUEUE_PASSWORD"] = "super-secret";
      process.env["VALKEY_QUEUE_SENTINEL_PASSWORD"] = "sentinel-secret";

      expect(SUPPORT_CONFIG_ALLOW_LIST).toContain("VALKEY_QUEUE_HOST");
      expect(SUPPORT_CONFIG_ALLOW_LIST).toContain("VALKEY_QUEUE_PORT");
      expect(SUPPORT_CONFIG_ALLOW_LIST).toContain("VALKEY_QUEUE_DB");
      expect(SUPPORT_CONFIG_ALLOW_LIST).not.toContain("VALKEY_QUEUE_PASSWORD");

      const config: JSONObject = getRedactedConfig();
      expect(config["VALKEY_QUEUE_HOST"]).toBe("queue-valkey.internal");
      expect(config["VALKEY_QUEUE_PORT"]).toBe("6380");
      expect(config["VALKEY_QUEUE_DB"]).toBe("1");
      expect(config["VALKEY_QUEUE_PASSWORD"]).toBeUndefined();
      expect(config["VALKEY_QUEUE_SENTINEL_PASSWORD"]).toBeUndefined();
    } finally {
      for (const [k, v] of Object.entries(saved)) {
        if (v === undefined) {
          delete process.env[k];
        } else {
          process.env[k] = v;
        }
      }
    }
  });
});
