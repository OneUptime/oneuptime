import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { Mock } from "jest-mock";
import type GracefulShutdown from "../../../Server/Utils/GracefulShutdown";
import type logger from "../../../Server/Utils/Logger";
import type Sleep from "../../../Types/Sleep";

/*
 * #12920: with a wrong VALKEY_PASSWORD the App logged "Connection is
 * closed." and exited after about 15 seconds, into a crash loop. ioredis
 * says why only in an 'error' event - connect() itself rejects without the
 * reason - and its own reconnects logged a line every few seconds. Until the
 * client is first ready, connect() keeps the reason ioredis gave and says it
 * once a round, with the setting to check; while the App starts it waits
 * until Valkey lets it in.
 */

type Listener = (...args: Array<unknown>) => void;

interface FakeClient {
  status: string;
  connectCalls: number;
  emit: (event: string, ...args: Array<unknown>) => void;
  listenerCount: (event: string) => number;
}

// What `new Redis(...)` made, in order.
const mockCreatedClients: Array<FakeClient> = [];

// How many connect() calls fail as a wrong password does.
const mockBehaviour: { failures: number } = { failures: 0 };

jest.mock("ioredis", () => {
  class MockRedis {
    public status: string = "wait";
    public connectCalls: number = 0;
    public disconnect: Mock<() => void> = jest.fn<() => void>();
    private handlers: Record<string, Array<Listener>> = {};

    public constructor() {
      mockCreatedClients.push(this as unknown as FakeClient);
    }

    public on(event: string, listener: Listener): unknown {
      (this.handlers[event] ||= []).push(listener);
      return this;
    }

    public once(event: string, listener: Listener): unknown {
      return this.on(event, listener);
    }

    public removeListener(event: string, listener: Listener): unknown {
      this.handlers[event] = (this.handlers[event] || []).filter(
        (handler: Listener) => {
          return handler !== listener;
        },
      );
      return this;
    }

    public listenerCount(event: string): number {
      return (this.handlers[event] || []).length;
    }

    public emit(event: string, ...args: Array<unknown>): void {
      for (const handler of [...(this.handlers[event] || [])]) {
        handler(...args);
      }
    }

    public connect(): Promise<void> {
      this.connectCalls++;

      if (this.connectCalls <= mockBehaviour.failures) {
        /*
         * What ioredis 5 does when AUTH fails: the reply in an 'error' event,
         * then the connection closes - connect() rejects without the reason
         * - and it reconnects in the background.
         */
        this.emit(
          "error",
          new Error(
            "WRONGPASS invalid username-password pair or user is disabled.",
          ),
        );
        this.emit("close");
        this.status = "reconnecting";
        this.emit("reconnecting", 2000);
        return Promise.reject(new Error("Connection is closed."));
      }

      this.status = "ready";
      this.emit("ready");
      return Promise.resolve();
    }
  }

  return { __esModule: true, Redis: MockRedis, default: MockRedis };
});

interface Loaded {
  Redis: { connect: () => Promise<unknown>; disconnect: () => Promise<void> };
  DatastoreWait: {
    waitAtBoot: (data: {
      datastores: Array<string>;
      env: Record<string, string>;
    }) => void;
    reset: () => void;
  };
  GracefulShutdown: typeof GracefulShutdown;
  lines: { error: Array<string>; warn: Array<string>; info: Array<string> };
  sleep: jest.Spied<typeof Sleep.sleep>;
}

const originalEnv: NodeJS.ProcessEnv = { ...process.env };

async function load(): Promise<Loaded> {
  for (const key of Object.keys(process.env)) {
    if (key.startsWith("VALKEY_") || key.startsWith("REDIS_")) {
      delete process.env[key];
    }
  }

  Object.assign(process.env, {
    VALKEY_HOST: "valkey",
    VALKEY_PORT: "6379",
    VALKEY_PASSWORD: "wrong-password",
  });
  mockCreatedClients.length = 0;
  jest.resetModules();

  const redisModule: { default: Loaded["Redis"] } = (await import(
    "../../../Server/Infrastructure/Redis"
  )) as unknown as { default: Loaded["Redis"] };
  const waitModule: { default: Loaded["DatastoreWait"] } = (await import(
    "../../../Server/Infrastructure/DatastoreWait"
  )) as unknown as { default: Loaded["DatastoreWait"] };
  const loggerModule: { default: typeof logger } = await import(
    "../../../Server/Utils/Logger"
  );
  const sleepModule: { default: typeof Sleep } = await import(
    "../../../Types/Sleep"
  );
  const gracefulShutdownModule: { default: typeof GracefulShutdown } =
    await import("../../../Server/Utils/GracefulShutdown");

  const lines: Loaded["lines"] = { error: [], warn: [], info: [] };

  jest.spyOn(loggerModule.default, "debug").mockImplementation(() => {
    return undefined;
  });

  for (const level of ["error", "warn", "info"] as const) {
    jest
      .spyOn(loggerModule.default, level)
      .mockImplementation((message: unknown) => {
        lines[level].push(
          message instanceof Error ? `Error: ${message.message}` : `${message}`,
        );
      });
  }

  jest
    .spyOn(gracefulShutdownModule.default, "registerHandler")
    .mockImplementation(() => {
      return undefined;
    });

  const sleep: jest.Spied<typeof Sleep.sleep> = jest
    .spyOn(sleepModule.default, "sleep")
    .mockImplementation(async () => {
      return undefined;
    });

  return {
    Redis: redisModule.default,
    DatastoreWait: waitModule.default,
    GracefulShutdown: gracefulShutdownModule.default,
    lines,
    sleep,
  };
}

afterEach(() => {
  process.env = { ...originalEnv };
  mockBehaviour.failures = 0;
  jest.restoreAllMocks();
  jest.resetModules();
});

const WAITING_LINE: RegExp =
  /^Waiting for Valkey at valkey:6379: authentication failed \(WRONGPASS\)\. Check VALKEY_PASSWORD in config\.env \(Helm: valkey\.auth\.password, or externalValkey\.password or its existingSecret\)\. Trying again in (\d+) s\.$/;

describe("Redis.connect says why Valkey turned it away", () => {
  test("while the App starts: waits, one line a round with the reason ioredis gave, until the password is right", async () => {
    const { Redis, DatastoreWait, lines, sleep } = await load();
    mockBehaviour.failures = 1;
    DatastoreWait.waitAtBoot({ datastores: ["valkey"], env: {} });

    // ioredis keeps reconnecting with the wrong password, then gets in.
    sleep.mockImplementation((async () => {
      const client: FakeClient = mockCreatedClients[0]!;

      if (sleep.mock.calls.length < 3) {
        client.emit(
          "error",
          new Error(
            "WRONGPASS invalid username-password pair or user is disabled.",
          ),
        );
        return;
      }

      client.status = "ready";
      client.emit("ready");
    }) as never);

    await Redis.connect();

    expect(lines.error).toHaveLength(3);
    expect(
      lines.error.map((line: string) => {
        return line.match(WAITING_LINE)?.[1];
      }),
    ).toEqual(["5", "10", "20"]);
    expect(lines.warn).toEqual([]);
    expect(lines.info).toEqual([
      expect.stringMatching(/^Connected to Valkey at valkey:6379 after /),
    ]);
    // connect() was called once: then ioredis reconnected by itself.
    expect(mockCreatedClients[0]!.connectCalls).toBe(1);
    // The pause listened for 'ready', and stopped listening.
    expect(mockCreatedClients[0]!.listenerCount("ready")).toBe(1);

    DatastoreWait.reset();
    await Redis.disconnect();
  });

  test("outside the App's start: gives up after three more rounds, with the reason, not 'Connection is closed.'", async () => {
    const { Redis, lines } = await load();
    mockBehaviour.failures = 100;

    await expect(Redis.connect()).rejects.toThrow("WRONGPASS");

    expect(lines.warn).toEqual([
      "Could not connect to Valkey at valkey:6379: authentication failed (WRONGPASS). Trying again in 5 s.",
      "Could not connect to Valkey at valkey:6379: authentication failed (WRONGPASS). Trying again in 5 s.",
      "Could not connect to Valkey at valkey:6379: authentication failed (WRONGPASS). Trying again in 5 s.",
    ]);
    expect(lines.error).toEqual([
      "Could not connect to Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret).",
      "Valkey Connection Failed",
      "Error: WRONGPASS invalid username-password pair or user is disabled.",
    ]);
  });

  test("once connected, a dropped connection is logged as before", async () => {
    const { Redis, lines } = await load();

    await Redis.connect();

    const client: FakeClient = mockCreatedClients[0]!;
    client.emit(
      "error",
      Object.assign(new Error("read ECONNRESET"), { code: "ECONNRESET" }),
    );
    client.emit("close");
    client.status = "reconnecting";
    client.emit("reconnecting", 50);

    expect(lines.error).toEqual([
      "Connection to Valkey Session Store timed out.",
    ]);
    expect(lines.warn).toEqual([
      "Valkey Session Store connection closed.",
      "Reconnecting to Valkey Session Store (delay: 50ms)...",
    ]);

    await Redis.disconnect();
  });

  test("during graceful shutdown, a dropped Valkey connection logs at warn instead of error", async () => {
    const { Redis, GracefulShutdown, lines } = await load();

    await Redis.connect();

    jest.spyOn(GracefulShutdown, "isInProgress").mockReturnValue(true);

    const client: FakeClient = mockCreatedClients[0]!;
    client.emit(
      "error",
      Object.assign(new Error("read ECONNRESET"), { code: "ECONNRESET" }),
    );

    expect(lines.error).toEqual([]);
    expect(lines.warn).toEqual([
      "Valkey Session Store connection closed during shutdown.",
    ]);

    await Redis.disconnect();
  });
});
