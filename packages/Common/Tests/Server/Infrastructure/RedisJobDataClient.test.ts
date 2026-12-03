import { afterEach, describe, expect, test } from "@jest/globals";
import { RedisOptions } from "ioredis";

/*
 * While the queue Valkey is separate (VALKEY_QUEUE_HOST and friends), what a
 * queued job reads lives there with the job, through a client of its own:
 * the job-data client. It is a plain non-blocking client with the command
 * timeout - not BullMQ's shared one, which has no timeout and retries a
 * command forever - made by connect() only when the queue Valkey is separate,
 * and connected in the background, so a process starts while it is away.
 */

interface FakeClient {
  options: RedisOptions;
  status: string;
  listeners: Record<string, Array<(...args: Array<unknown>) => void>>;
  connect: jest.Mock;
  disconnect: jest.Mock;
  ping: jest.Mock;
  on: (event: string, listener: (...args: Array<unknown>) => void) => unknown;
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
    public ping: jest.Mock = jest.fn().mockResolvedValue("PONG");

    public constructor(options: RedisOptions) {
      this.options = options;
      const isFirst: boolean = mockCreatedClients.length === 0;

      /*
       * The shared client connects; any other never answers, as a queue
       * Valkey that is away would not: startup must not wait for it.
       */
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
    isConnected: () => boolean;
    getJobDataClient: () => unknown;
    isJobDataConnected: () => boolean;
    getJobDataLeftoverClient: () => unknown;
    isQueueValkeySeparate: () => boolean;
    checkQueueConnectionStatus: () => Promise<boolean>;
    checkConnnectionStatus: () => Promise<boolean>;
  };
}

interface JobDataRedisShape {
  default: {
    getClient: () => unknown;
    isConnected: () => boolean;
    getConnectedClient: () => unknown;
    getLeftoverClient: () => unknown;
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
  JobDataRedis: JobDataRedisShape["default"];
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
  const jobDataModule: JobDataRedisShape = (await import(
    "../../../Server/Infrastructure/JobDataRedis"
  )) as unknown as JobDataRedisShape;
  const appMetricsModule: {
    default: { registerRedisConnectionGauge: unknown };
  } = (await import(
    "../../../Server/Utils/Telemetry/AppMetrics"
  )) as unknown as {
    default: { registerRedisConnectionGauge: unknown };
  };

  return {
    Redis: redisModule.default,
    JobDataRedis: jobDataModule.default,
    appMetrics: appMetricsModule.default,
  };
}

afterEach(() => {
  process.env = { ...originalEnv };
  jest.restoreAllMocks();
  jest.resetModules();
});

describe("Redis job-data client while the queues share the cache Valkey", () => {
  test("is the shared client, and connect() makes no other", async () => {
    const { Redis, JobDataRedis } = await load(SHARED);

    await Redis.connect();

    expect(mockCreatedClients).toHaveLength(1);
    expect(Redis.getJobDataClient()).toBe(Redis.getClient());
    expect(Redis.isJobDataConnected()).toBe(true);
    // Nowhere else to look for a job's data.
    expect(Redis.getJobDataLeftoverClient()).toBeNull();

    expect(JobDataRedis.getConnectedClient()).toBe(Redis.getClient());
    expect(JobDataRedis.getLeftoverClient()).toBeNull();

    await Redis.disconnect();
  });
});

describe("Redis job-data client while the queue Valkey is separate", () => {
  test("is none before connect(): stores fail rather than write to the cache Valkey", async () => {
    const { Redis, JobDataRedis } = await load(SPLIT);

    expect(Redis.isQueueValkeySeparate()).toBe(true);
    expect(Redis.getJobDataClient()).toBeNull();
    expect(Redis.isJobDataConnected()).toBe(false);
    expect(JobDataRedis.getConnectedClient()).toBeNull();
  });

  test("connect() makes it on the queue Valkey, non-blocking with the command timeout, and does not wait for it", async () => {
    const { Redis, JobDataRedis } = await load(SPLIT);

    // Resolves although the queue Valkey never answers.
    await Redis.connect();

    expect(mockCreatedClients).toHaveLength(2);
    const shared: FakeClient = mockCreatedClients[0]!;
    const jobData: FakeClient = mockCreatedClients[1]!;

    expect(shared.options.host).toBe("cache-valkey");
    expect(jobData.options.host).toBe("queue-valkey");
    expect(jobData.options.port).toBe(6380);
    expect(jobData.options.db).toBe(2);
    expect(jobData.options.password).toBe("queue-password");
    // Not BullMQ's: it gives up on a command, so a request never hangs on it.
    expect(jobData.options.commandTimeout).toBe(7500);
    expect(jobData.options.maxRetriesPerRequest).not.toBeNull();
    expect(jobData.connect).toHaveBeenCalledTimes(1);
    // Its errors are logged, never thrown at the process.
    expect(jobData.listeners["error"]).toHaveLength(1);

    expect(Redis.getJobDataClient()).toBe(jobData);
    expect(Redis.isJobDataConnected()).toBe(false);
    expect(JobDataRedis.getConnectedClient()).toBeNull();

    jobData.status = "ready";

    expect(Redis.isJobDataConnected()).toBe(true);
    expect(JobDataRedis.getConnectedClient()).toBe(jobData);
    // A job's data stored before the split is looked for on the cache Valkey.
    expect(Redis.getJobDataLeftoverClient()).toBe(shared);
    expect(JobDataRedis.getLeftoverClient()).toBe(shared);

    shared.status = "reconnecting";
    expect(Redis.getJobDataLeftoverClient()).toBeNull();

    await Redis.disconnect();
  });

  test("disconnect() closes it", async () => {
    const { Redis } = await load(SPLIT);

    await Redis.connect();
    const jobData: FakeClient = mockCreatedClients[1]!;

    await Redis.disconnect();

    expect(jobData.disconnect).toHaveBeenCalledTimes(1);
    expect(Redis.getJobDataClient()).toBeNull();
  });

  test("the queue Valkey's connection check pings it, also where BullMQ has no client yet", async () => {
    const { Redis } = await load(SPLIT);

    await Redis.connect();
    const jobData: FakeClient = mockCreatedClients[1]!;

    // Still connecting: not asked, and not connected.
    await expect(Redis.checkQueueConnectionStatus()).resolves.toBe(false);
    await expect(Redis.checkConnnectionStatus()).resolves.toBe(false);
    expect(jobData.ping).not.toHaveBeenCalled();

    jobData.status = "ready";
    mockCreatedClients[0]!.ping.mockResolvedValue("PONG");

    await expect(Redis.checkQueueConnectionStatus()).resolves.toBe(true);
    await expect(Redis.checkConnnectionStatus()).resolves.toBe(true);

    jobData.ping.mockRejectedValueOnce(new Error("ECONNRESET"));
    await expect(Redis.checkQueueConnectionStatus()).resolves.toBe(false);

    await Redis.disconnect();
  });

  test("it is in the connection gauge", async () => {
    const { Redis, appMetrics } = await load(SPLIT);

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

    expect(readGauge()).toEqual([
      { client: "primary", connected: 1 },
      { client: "job-data", connected: 0 },
    ]);

    mockCreatedClients[1]!.status = "ready";

    expect(readGauge()).toEqual([
      { client: "primary", connected: 1 },
      { client: "job-data", connected: 1 },
    ]);

    await Redis.disconnect();
  });
});
