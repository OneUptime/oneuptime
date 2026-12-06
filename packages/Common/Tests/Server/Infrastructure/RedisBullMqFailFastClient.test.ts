import { afterEach, describe, expect, test } from "@jest/globals";
import { RedisOptions } from "ioredis";

/*
 * A job added outside a queue job goes through a client of its own on the
 * queue Valkey: the fail-fast client (#12923). Unlike BullMQ's shared
 * client, it holds no command for later - no offline queue, no command sent
 * again after its connection dropped - and it has the command timeout. It
 * is made when an add first asks for it, and connected then, by Redis
 * itself: a BullMQ Queue that made the first connect itself, and saw it
 * fail, stays failed.
 */

interface FakeClient {
  options: RedisOptions;
  status: string;
  listeners: Record<string, Array<(...args: Array<unknown>) => void>>;
  connect: jest.Mock;
  disconnect: jest.Mock;
  ping: jest.Mock;
}

// What `new Redis(...)` made, in order: the shared client first.
const mockCreatedClients: Array<FakeClient> = [];

jest.mock("ioredis", () => {
  class MockRedis {
    public options: RedisOptions;
    public status: string = "wait";
    public listeners: Record<string, Array<(...args: Array<unknown>) => void>> =
      {};
    public connect: jest.Mock;
    public disconnect: jest.Mock = jest.fn();
    public ping: jest.Mock = jest.fn().mockResolvedValue("PONG" as never);

    public constructor(options: RedisOptions) {
      this.options = options;
      const isFirst: boolean = mockCreatedClients.length === 0;

      // The shared client connects; any other is still connecting.
      this.connect = jest.fn(() => {
        if (isFirst) {
          this.status = "ready";
          return Promise.resolve();
        }

        this.status = "connecting";
        return new Promise<void>(() => {});
      });

      mockCreatedClients.push(this as unknown as FakeClient);
    }

    public on(
      event: string,
      listener: (...args: Array<unknown>) => void,
    ): unknown {
      (this.listeners[event] ||= []).push(listener);
      return this;
    }
  }

  return { __esModule: true, Redis: MockRedis, default: MockRedis };
});

interface RedisModuleShape {
  default: {
    connect: () => Promise<unknown>;
    disconnect: () => Promise<void>;
    getClient: () => unknown;
    getBullMqClient: () => unknown;
    getBullMqFailFastClient: () => FakeClient | null;
    getBullMQFailFastOptions: () => RedisOptions;
    getBullMQOptions: () => RedisOptions;
    checkQueueConnectionStatus: () => Promise<boolean>;
  };
}

const MANAGED_KEYS: Array<string> = [
  "HOST",
  "PORT",
  "DB",
  "PASSWORD",
  "SENTINELS",
  "SENTINEL_NAME",
  "COMMAND_TIMEOUT_MS",
  "QUEUE_HOST",
  "QUEUE_PORT",
  "QUEUE_DB",
  "QUEUE_PASSWORD",
  "QUEUE_SENTINELS",
  "QUEUE_SENTINEL_NAME",
].flatMap((suffix: string) => {
  return [`VALKEY_${suffix}`, `REDIS_${suffix}`];
});

const originalEnv: NodeJS.ProcessEnv = { ...process.env };

const SPLIT: Record<string, string> = {
  VALKEY_HOST: "cache-valkey",
  VALKEY_PORT: "6379",
  VALKEY_DB: "0",
  VALKEY_QUEUE_HOST: "queue-valkey",
  VALKEY_QUEUE_PORT: "6380",
  VALKEY_QUEUE_DB: "2",
  VALKEY_QUEUE_PASSWORD: "queue-password",
  VALKEY_COMMAND_TIMEOUT_MS: "7500",
};

const SHARED: Record<string, string> = {
  VALKEY_HOST: "cache-valkey",
  VALKEY_PORT: "6379",
  VALKEY_DB: "0",
};

async function load(env: Record<string, string>): Promise<{
  Redis: RedisModuleShape["default"];
  appMetrics: { registerRedisConnectionGauge: unknown };
}> {
  for (const key of MANAGED_KEYS) {
    delete process.env[key];
  }

  Object.assign(process.env, env);
  mockCreatedClients.length = 0;
  jest.resetModules();

  const redisModule: RedisModuleShape = (await import(
    "../../../Server/Infrastructure/Redis"
  )) as unknown as RedisModuleShape;
  const appMetricsModule: {
    default: { registerRedisConnectionGauge: unknown };
  } = (await import(
    "../../../Server/Utils/Telemetry/AppMetrics"
  )) as unknown as {
    default: { registerRedisConnectionGauge: unknown };
  };

  return { Redis: redisModule.default, appMetrics: appMetricsModule.default };
}

afterEach(() => {
  process.env = { ...originalEnv };
  jest.restoreAllMocks();
  jest.resetModules();
});

describe("the fail-fast client's options", () => {
  test("hold no command for later, give a command up after the command timeout, and point at the queue Valkey", async () => {
    const { Redis } = await load(SPLIT);
    const options: RedisOptions = Redis.getBullMQFailFastOptions();

    // A command sent while it is not ready fails at once.
    expect(options.enableOfflineQueue).toBe(false);
    // One in flight as its connection drops fails then, and is not sent again.
    expect(options.maxRetriesPerRequest).toBe(0);
    expect(options.autoResendUnfulfilledCommands).toBe(false);
    expect(options.commandTimeout).toBe(7500);

    expect(options.host).toBe("queue-valkey");
    expect(options.port).toBe(6380);
    expect(options.db).toBe(2);
    expect(options.password).toBe("queue-password");
    expect(options.lazyConnect).toBe(true);
  });

  test("leave BullMQ's shared client as it was: it waits for Valkey, as its workers need", async () => {
    const { Redis } = await load(SPLIT);
    const options: RedisOptions = Redis.getBullMQOptions();

    expect(options.maxRetriesPerRequest).toBeNull();
    expect(options.enableOfflineQueue).toBeUndefined();
    expect(options.commandTimeout).toBeUndefined();
  });
});

describe("the fail-fast client", () => {
  test("is none before connect(): an add goes through BullMQ's shared connection, as before", async () => {
    const { Redis } = await load(SHARED);

    expect(Redis.getBullMqFailFastClient()).toBeNull();
    expect(mockCreatedClients).toHaveLength(0);
  });

  test("is made when first asked for, connected then, and the same one after", async () => {
    const { Redis } = await load(SHARED);

    await Redis.connect();
    expect(mockCreatedClients).toHaveLength(1);

    const client: FakeClient | null = Redis.getBullMqFailFastClient();

    expect(mockCreatedClients).toHaveLength(2);
    expect(client).toBe(mockCreatedClients[1]);
    expect(client!.connect).toHaveBeenCalledTimes(1);
    expect(client!.status).toBe("connecting");
    // Not BullMQ's shared client.
    expect(client).not.toBe(Redis.getBullMqClient());
    // Its errors are listened to, never thrown at the process.
    expect(client!.listeners["error"]).toHaveLength(1);

    expect(Redis.getBullMqFailFastClient()).toBe(client);
    expect(mockCreatedClients).toHaveLength(2);

    // One that ended is made again.
    client!.status = "end";
    const next: FakeClient | null = Redis.getBullMqFailFastClient();

    expect(next).not.toBe(client);
    expect(mockCreatedClients).toHaveLength(3);

    await Redis.disconnect();
  });

  test("disconnect() closes it", async () => {
    const { Redis } = await load(SHARED);

    await Redis.connect();
    const client: FakeClient | null = Redis.getBullMqFailFastClient();

    await Redis.disconnect();

    expect(client!.disconnect).toHaveBeenCalledTimes(1);
    expect(Redis.getBullMqFailFastClient()).toBeNull();
  });

  test("is in the connection gauge once it is made", async () => {
    const { Redis, appMetrics } = await load(SHARED);

    let readGauge: () => Array<{ client: string; connected: number }> = () => {
      return [];
    };

    jest
      .spyOn(
        appMetrics as {
          registerRedisConnectionGauge: (
            read: () => Array<{ client: string; connected: number }>,
          ) => void;
        },
        "registerRedisConnectionGauge",
      )
      .mockImplementation(
        (read: () => Array<{ client: string; connected: number }>) => {
          readGauge = read;
        },
      );

    await Redis.connect();

    expect(readGauge()).toEqual([{ client: "primary", connected: 1 }]);

    const client: FakeClient | null = Redis.getBullMqFailFastClient();

    expect(readGauge()).toEqual([
      { client: "primary", connected: 1 },
      { client: "bullmq-fail-fast", connected: 0 },
    ]);

    client!.status = "ready";

    expect(readGauge()).toEqual([
      { client: "primary", connected: 1 },
      { client: "bullmq-fail-fast", connected: 1 },
    ]);

    await Redis.disconnect();
  });
});
