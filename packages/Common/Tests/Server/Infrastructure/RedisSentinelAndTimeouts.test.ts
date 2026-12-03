import { afterEach, describe, expect, it, jest } from "@jest/globals";
import type { Mock } from "jest-mock";
import { RedisOptions } from "ioredis";

interface RedisModuleShape {
  default: {
    getRedisOptions: (params?: {
      allowBlockingCommands?: boolean;
      useQueueOverrides?: boolean;
    }) => RedisOptions;
    getBullMQOptions: () => RedisOptions;
    getBullMQConnection: () => RedisOptions;
    getClient: () => unknown;
    getBullMqClient: () => unknown;
    isQueueValkeySeparate: () => boolean;
    checkQueueConnectionStatus: () => Promise<boolean>;
    checkConnnectionStatus: () => Promise<boolean>;
    disconnect: () => Promise<void>;
    computeRetryDelay: (times: number) => number;
  };
}

const MANAGED_SUFFIXES: Array<string> = [
  "HOST",
  "PORT",
  "DB",
  "USERNAME",
  "PASSWORD",
  "SENTINELS",
  "SENTINEL_NAME",
  "SENTINEL_USERNAME",
  "SENTINEL_PASSWORD",
  "CONNECT_TIMEOUT_MS",
  "COMMAND_TIMEOUT_MS",
  "TLS_CA",
  "TLS_CERT",
  "TLS_KEY",
  "TLS_SENTINEL_MODE",
  "QUEUE_HOST",
  "QUEUE_PORT",
  "QUEUE_DB",
  "QUEUE_USERNAME",
  "QUEUE_PASSWORD",
  "QUEUE_SENTINELS",
  "QUEUE_SENTINEL_NAME",
  "QUEUE_SENTINEL_USERNAME",
  "QUEUE_SENTINEL_PASSWORD",
];

const MANAGED_KEYS: Array<string> = MANAGED_SUFFIXES.flatMap(
  (suffix: string) => {
    return [`VALKEY_${suffix}`, `REDIS_${suffix}`];
  },
);

const originalEnv: NodeJS.ProcessEnv = { ...process.env };

async function loadRedis(
  overrides: Record<string, string | undefined>,
): Promise<RedisModuleShape["default"]> {
  for (const key of MANAGED_KEYS) {
    delete process.env[key];
  }

  for (const [key, value] of Object.entries(overrides)) {
    if (value === undefined) {
      delete process.env[key];
    } else {
      process.env[key] = value;
    }
  }

  jest.resetModules();

  const mod: RedisModuleShape = (await import(
    "../../../Server/Infrastructure/Redis"
  )) as unknown as RedisModuleShape;

  return mod.default;
}

afterEach(() => {
  process.env = { ...originalEnv };
  jest.resetModules();
});

describe("Redis Sentinel, timeout hardening, and optional queue separation", () => {
  it("sets explicit connectTimeout, commandTimeout, keepAlive, and jittered retryStrategy on non-blocking client", async () => {
    const Redis: RedisModuleShape["default"] = await loadRedis({});
    const opts: RedisOptions = Redis.getRedisOptions();

    expect(opts.host).toBe("redis");
    expect(opts.port).toBe(6379);
    expect(opts.keepAlive).toBe(30_000);
    expect(opts.connectTimeout).toBe(10_000);
    expect(opts.commandTimeout).toBe(10_000);
    expect(typeof opts.retryStrategy).toBe("function");

    const d1: number = Redis.computeRetryDelay(1);
    const d10: number = Redis.computeRetryDelay(10);
    expect(d1).toBeGreaterThanOrEqual(50);
    expect(d1).toBeLessThanOrEqual(5_000);
    expect(d10).toBeGreaterThanOrEqual(1_000);
    expect(d10).toBeLessThanOrEqual(5_000);
  });

  it("omits commandTimeout on BullMQ options so blocking worker commands never time out", async () => {
    const Redis: RedisModuleShape["default"] = await loadRedis({
      VALKEY_CONNECT_TIMEOUT_MS: "4500",
      VALKEY_COMMAND_TIMEOUT_MS: "7500",
    });

    const regularOpts: RedisOptions = Redis.getRedisOptions();
    expect(regularOpts.connectTimeout).toBe(4500);
    expect(regularOpts.commandTimeout).toBe(7500);

    const bullOpts: RedisOptions = Redis.getBullMQOptions();
    expect(bullOpts.connectTimeout).toBe(4500);
    expect(bullOpts.commandTimeout).toBeUndefined();
    expect(bullOpts.maxRetriesPerRequest).toBeNull();
    expect(bullOpts.enableReadyCheck).toBe(false);
  });

  it("allows disabling commandTimeout by setting VALKEY_COMMAND_TIMEOUT_MS=0", async () => {
    const Redis: RedisModuleShape["default"] = await loadRedis({
      VALKEY_COMMAND_TIMEOUT_MS: "0",
    });

    expect(Redis.getRedisOptions().commandTimeout).toBeUndefined();
  });

  it("configures ioredis Sentinel mode from VALKEY_SENTINELS and VALKEY_SENTINEL_NAME", async () => {
    const Redis: RedisModuleShape["default"] = await loadRedis({
      VALKEY_SENTINELS:
        "sentinel-0.valkey:26379, sentinel-1.valkey:26380, [::1]:26381, sentinel-3.valkey",
      VALKEY_SENTINEL_NAME: "mymaster",
      VALKEY_SENTINEL_USERNAME: "sentinel-user",
      VALKEY_SENTINEL_PASSWORD: "sentinel-secret",
      VALKEY_TLS_CA: "ca-pem",
      VALKEY_TLS_SENTINEL_MODE: "true",
    });

    const opts: RedisOptions = Redis.getRedisOptions();

    expect(opts.sentinels).toEqual([
      { host: "sentinel-0.valkey", port: 26379 },
      { host: "sentinel-1.valkey", port: 26380 },
      { host: "::1", port: 26381 },
      { host: "sentinel-3.valkey", port: 26379 },
    ]);
    expect(opts.name).toBe("mymaster");
    expect(opts.sentinelUsername).toBe("sentinel-user");
    expect(opts.sentinelPassword).toBe("sentinel-secret");
    expect(opts.enableTLSForSentinelMode).toBe(true);
    expect(opts.sentinelTLS).toEqual(opts.tls);
    expect(typeof opts.sentinelRetryStrategy).toBe("function");
    expect(opts.host).toBeUndefined();
    expect(opts.port).toBeUndefined();
  });

  it("supports deprecated REDIS_SENTINELS / REDIS_SENTINEL_NAME fallback", async () => {
    const Redis: RedisModuleShape["default"] = await loadRedis({
      VALKEY_SENTINELS: "",
      REDIS_SENTINELS: "s1.internal:26379,s2.internal:26379",
      VALKEY_SENTINEL_NAME: "",
      REDIS_SENTINEL_NAME: "oneuptime-primary",
      REDIS_SENTINEL_PASSWORD: "legacy-password",
    });

    const opts: RedisOptions = Redis.getRedisOptions();

    expect(opts.sentinels).toEqual([
      { host: "s1.internal", port: 26379 },
      { host: "s2.internal", port: 26379 },
    ]);
    expect(opts.name).toBe("oneuptime-primary");
    expect(opts.sentinelPassword).toBe("legacy-password");
  });

  it("supports optional dedicated Valkey backend for BullMQ queues", async () => {
    const Redis: RedisModuleShape["default"] = await loadRedis({
      VALKEY_HOST: "cache-valkey",
      VALKEY_PORT: "6379",
      VALKEY_DB: "0",
      VALKEY_QUEUE_HOST: "queue-valkey",
      VALKEY_QUEUE_PORT: "6380",
      VALKEY_QUEUE_DB: "2",
      VALKEY_QUEUE_PASSWORD: "queue-password",
    });

    const cacheOpts: RedisOptions = Redis.getRedisOptions();
    expect(cacheOpts.host).toBe("cache-valkey");
    expect(cacheOpts.port).toBe(6379);
    expect(cacheOpts.db).toBe(0);

    const queueOpts: RedisOptions = Redis.getBullMQOptions();
    expect(queueOpts.host).toBe("queue-valkey");
    expect(queueOpts.port).toBe(6380);
    expect(queueOpts.db).toBe(2);
    expect(queueOpts.password).toBe("queue-password");
    expect(queueOpts.commandTimeout).toBeUndefined();
    expect(Redis.isQueueValkeySeparate()).toBe(true);
  });

  it("reports isQueueValkeySeparate accurately for unsplit, standalone override, DB override, and Sentinel override", async () => {
    const unsplit: RedisModuleShape["default"] = await loadRedis({
      VALKEY_HOST: "cache-valkey",
      VALKEY_PORT: "6379",
      VALKEY_DB: "0",
    });
    expect(unsplit.isQueueValkeySeparate()).toBe(false);

    const sameExplicit: RedisModuleShape["default"] = await loadRedis({
      VALKEY_HOST: "cache-valkey",
      VALKEY_PORT: "6379",
      VALKEY_DB: "0",
      VALKEY_QUEUE_HOST: "cache-valkey",
      VALKEY_QUEUE_PORT: "6379",
      VALKEY_QUEUE_DB: "0",
    });
    expect(sameExplicit.isQueueValkeySeparate()).toBe(false);

    const diffDb: RedisModuleShape["default"] = await loadRedis({
      VALKEY_HOST: "cache-valkey",
      VALKEY_DB: "0",
      VALKEY_QUEUE_DB: "1",
    });
    expect(diffDb.isQueueValkeySeparate()).toBe(true);

    const diffSentinel: RedisModuleShape["default"] = await loadRedis({
      VALKEY_HOST: "cache-valkey",
      VALKEY_QUEUE_SENTINELS: "q-s1:26379,q-s2:26379",
      VALKEY_QUEUE_SENTINEL_NAME: "queue-master",
    });
    expect(diffSentinel.isQueueValkeySeparate()).toBe(true);
  });

  it("checks both primary and separate queue Valkey in checkConnnectionStatus and checkQueueConnectionStatus", async () => {
    const Redis: RedisModuleShape["default"] = await loadRedis({
      VALKEY_HOST: "cache-valkey",
      VALKEY_QUEUE_HOST: "queue-valkey",
    });

    const primaryClient: { status: string; ping: Mock<() => Promise<string>> } =
      {
        status: "ready",
        ping: jest.fn<() => Promise<string>>().mockResolvedValue("PONG"),
      };
    const queueClient: { status: string; ping: Mock<() => Promise<string>> } = {
      status: "ready",
      ping: jest.fn<() => Promise<string>>().mockResolvedValue("PONG"),
    };

    const internals: { client: unknown; bullMqClient: unknown } =
      Redis as unknown as { client: unknown; bullMqClient: unknown };
    internals.client = primaryClient;
    internals.bullMqClient = queueClient;

    expect(Redis.getBullMqClient()).toBe(queueClient);
    await expect(Redis.checkQueueConnectionStatus()).resolves.toBe(true);
    await expect(Redis.checkConnnectionStatus()).resolves.toBe(true);

    // Queue Valkey reconnecting fails both checks without hanging on offline queue.
    queueClient.status = "reconnecting";
    queueClient.ping.mockClear();
    await expect(Redis.checkQueueConnectionStatus()).resolves.toBe(false);
    await expect(Redis.checkConnnectionStatus()).resolves.toBe(false);
    expect(queueClient.ping).not.toHaveBeenCalled();

    // Queue Valkey ping error fails both checks.
    queueClient.status = "ready";
    queueClient.ping.mockRejectedValueOnce(new Error("ECONNRESET"));
    await expect(Redis.checkConnnectionStatus()).resolves.toBe(false);
  });

  it("disconnects primary and BullMQ clients even while status is reconnecting", async () => {
    const Redis: RedisModuleShape["default"] = await loadRedis({});

    const primaryClient: { status: string; disconnect: Mock } = {
      status: "reconnecting",
      disconnect: jest.fn(),
    };
    const queueClient: { status: string; disconnect: Mock } = {
      status: "reconnecting",
      disconnect: jest.fn(),
    };

    const internals: { client: unknown; bullMqClient: unknown } =
      Redis as unknown as { client: unknown; bullMqClient: unknown };
    internals.client = primaryClient;
    internals.bullMqClient = queueClient;

    await Redis.disconnect();

    expect(primaryClient.disconnect).toHaveBeenCalledTimes(1);
    expect(queueClient.disconnect).toHaveBeenCalledTimes(1);
    expect(Redis.getClient()).toBeNull();
    expect(Redis.getBullMqClient()).toBeNull();
  });
});
