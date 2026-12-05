jest.mock("../../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      trace: jest.fn(),
    },
  };
});

import crypto from "crypto";
import Redis from "../../../../Server/Infrastructure/Redis";
import {
  clearEnvironmentConfigWarnings,
  parseIntEnvVar,
} from "../../../../Server/EnvironmentConfig";
import GracefulShutdown from "../../../../Server/Utils/GracefulShutdown";
import ProcessRegistry, {
  BOOTS_KEPT_AT_MOST,
  FATAL_END_TIMEOUT_MS,
  PROCESS_BOOTS_KEY,
  PROCESS_VIEWS_KEY,
  ProcessRegistryClient,
  SETTINGS_FINGERPRINT_CONTEXT,
  getSettingsFingerprints,
} from "../../../../Server/Utils/InstanceHealth/ProcessRegistry";
import {
  PROCESS_COMPARED_SETTINGS,
  PROCESS_VIEW_KEPT_FOR_MS,
  ProcessBootRecord,
  ProcessEnd,
  ProcessFleet,
  ProcessView,
} from "../../../../Types/InstallationHealth/ProcessHealth";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";

/*
 * WHAT EACH SERVER PROCESS WRITES TO VALKEY (#12763): its view every ten
 * seconds, under its host and role; its start, with what the boot before
 * it on the same host last reported; "stopped" when it is asked to stop;
 * "failed to start" with its error's first line. None of it may hold a
 * process up or throw: a Valkey that fails or hangs is a write dropped, a
 * read that answers null.
 */

// A Valkey of one hash and one list, as the registry uses them.
class FakeValkey implements ProcessRegistryClient {
  public hashes: Map<string, Map<string, string>> = new Map();
  public lists: Map<string, Array<string>> = new Map();
  public expires: Map<string, number> = new Map();
  public deleted: Array<string> = [];
  public mode: "answers" | "fails" | "hangs" = "answers";

  public async hset(
    key: string,
    field: string,
    value: string,
  ): Promise<number> {
    await this.answer();
    const hash: Map<string, string> = this.hashes.get(key) || new Map();

    hash.set(field, value);
    this.hashes.set(key, hash);
    return 1;
  }

  public async hget(key: string, field: string): Promise<string | null> {
    await this.answer();
    return this.hashes.get(key)?.get(field) ?? null;
  }

  public async hgetall(key: string): Promise<Record<string, string>> {
    await this.answer();
    return Object.fromEntries(this.hashes.get(key)?.entries() || []);
  }

  public async hdel(key: string, ...fields: Array<string>): Promise<number> {
    await this.answer();

    for (const field of fields) {
      this.hashes.get(key)?.delete(field);
      this.deleted.push(field);
    }

    return fields.length;
  }

  public async expire(key: string, seconds: number): Promise<number> {
    await this.answer();
    this.expires.set(key, seconds);
    return 1;
  }

  public async lpush(key: string, value: string): Promise<number> {
    await this.answer();
    const list: Array<string> = this.lists.get(key) || [];

    list.unshift(value);
    this.lists.set(key, list);
    return list.length;
  }

  public async ltrim(
    key: string,
    start: number,
    stop: number,
  ): Promise<string> {
    await this.answer();
    this.lists.set(key, (this.lists.get(key) || []).slice(start, stop + 1));
    return "OK";
  }

  public async lrange(
    key: string,
    start: number,
    stop: number,
  ): Promise<Array<string>> {
    await this.answer();
    return (this.lists.get(key) || []).slice(start, stop + 1);
  }

  public boots(): Array<ProcessBootRecord> {
    return (this.lists.get(PROCESS_BOOTS_KEY) || []).map(
      (text: string): ProcessBootRecord => {
        return JSON.parse(text) as ProcessBootRecord;
      },
    );
  }

  public views(): Record<string, ProcessView> {
    return Object.fromEntries(
      Array.from(this.hashes.get(PROCESS_VIEWS_KEY)?.entries() || []).map(
        ([field, text]: [string, string]): [string, ProcessView] => {
          return [field, JSON.parse(text) as ProcessView];
        },
      ),
    );
  }

  private answer(): Promise<void> {
    if (this.mode === "fails") {
      return Promise.reject(new Error("ECONNREFUSED"));
    }

    if (this.mode === "hangs") {
      return new Promise<void>(() => {
        // Never answers.
      });
    }

    return Promise.resolve();
  }
}

async function settle(): Promise<void> {
  for (let i: number = 0; i < 20; i++) {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
  }
}

function predecessor(overrides: Partial<ProcessView> = {}): ProcessView {
  return {
    bootId: "boot-before",
    hostname: "oneuptime-app-1",
    role: "all",
    version: "18.2.0",
    startedAt: new Date(Date.now() - 30 * 60 * 1000).toISOString(),
    reportedAt: new Date(Date.now() - 20 * 1000).toISOString(),
    heapUsedBytes: 1940,
    heapLimitBytes: 2000,
    rssBytes: 100,
    memoryLimitBytes: 4000,
    longestGcPauseMs: 3,
    samples: [],
    ...overrides,
  };
}

let valkey: FakeValkey;
let shutdownBegins: () => void;
let registerHandler: SpyInstance<typeof GracefulShutdown.registerHandler>;

beforeEach(() => {
  valkey = new FakeValkey();
  process.env["POD_NAME"] = "oneuptime-app-1";

  const shutdown: Promise<void> = new Promise<void>((resolve: () => void) => {
    shutdownBegins = resolve;
  });

  jest.spyOn(GracefulShutdown, "whenStarted").mockReturnValue(shutdown);
  registerHandler = jest
    .spyOn(GracefulShutdown, "registerHandler")
    .mockImplementation(() => {
      // The test's process installs no signal listener.
    });
});

afterEach(() => {
  ProcessRegistry.stop();
  delete process.env["POD_NAME"];
  jest.restoreAllMocks();
});

describe("a process that starts", () => {
  test("says it started, with what the boot before it on its host last reported, and writes its view", async () => {
    await valkey.hset(
      PROCESS_VIEWS_KEY,
      "oneuptime-app-1|all",
      JSON.stringify(predecessor()),
    );

    ProcessRegistry.start({ role: "all", client: valkey });
    await settle();

    const boots: Array<ProcessBootRecord> = valkey.boots();

    expect(boots).toHaveLength(1);
    expect(boots[0]!.event).toBe("started");
    expect(boots[0]!.hostname).toBe("oneuptime-app-1");
    expect(boots[0]!.role).toBe("all");
    expect(boots[0]!.previous).toMatchObject({
      bootId: "boot-before",
      version: "18.2.0",
      // Its heap was at 97% of its limit: probably out of memory.
      memoryPercent: 97,
    });

    const view: ProcessView = valkey.views()["oneuptime-app-1|all"]!;

    expect(view.bootId).toBe(boots[0]!.bootId);
    expect(view.bootId).not.toBe("boot-before");
    expect(view.samples).toHaveLength(1);
    expect(view.heapLimitBytes).toBeGreaterThan(0);
    expect(valkey.expires.get(PROCESS_BOOTS_KEY)).toBeGreaterThan(0);
    expect(valkey.expires.get(PROCESS_VIEWS_KEY)).toBeGreaterThan(0);

    // Its stop is waited for with the HTTP server, before Valkey's connection closes.
    expect(registerHandler).toHaveBeenCalledWith(
      "process-registry",
      10,
      expect.any(Function),
    );
  });

  test("keeps its last three reports, and the boots it keeps are bounded", async () => {
    ProcessRegistry.start({ role: "worker", client: valkey });
    await settle();

    for (let i: number = 0; i < 5; i++) {
      await ProcessRegistry.report();
    }

    expect(valkey.views()["oneuptime-app-1|worker"]!.samples).toHaveLength(3);

    for (let i: number = 0; i < BOOTS_KEPT_AT_MOST + 5; i++) {
      await ProcessRegistry.recordCrash({
        role: "worker",
        error: new Error("x"),
        client: valkey,
      });
    }

    expect(valkey.boots()).toHaveLength(BOOTS_KEPT_AT_MOST);
  });

  test("asked to stop, it says so and takes its view away, and writes no view after", async () => {
    ProcessRegistry.start({ role: "all", client: valkey });
    await settle();

    shutdownBegins();
    await settle();

    expect(valkey.boots()[0]!.event).toBe(ProcessEnd.Stopped);
    expect(valkey.views()).toEqual({});

    await ProcessRegistry.report();
    await ProcessRegistry.recordStopped();

    expect(valkey.views()).toEqual({});
    expect(
      valkey.boots().filter((boot: ProcessBootRecord): boolean => {
        return boot.event === ProcessEnd.Stopped;
      }),
    ).toHaveLength(1);
  });

  /*
   * #12922: after an uncaught exception, ProcessFaults sets the exit code
   * to 1 and starts the shutdown itself. That boot crashed: a loop of them
   * is a process that keeps restarting, never a run of stops.
   */
  describe("after an uncaught exception", () => {
    const exitCodeBefore: typeof process.exitCode = process.exitCode;

    afterEach(() => {
      process.exitCode = exitCodeBefore;
    });

    const throwUncaught: (error: Error) => void = (error: Error): void => {
      // What Node emits before ProcessFaults' own listener runs.
      process.emit("uncaughtExceptionMonitor", error, "uncaughtException");
    };

    test("the shutdown it starts with exit code 1 says it crashed, with the exception's first line, redacted", async () => {
      ProcessRegistry.start({ role: "worker", client: valkey });
      await settle();

      throwUncaught(
        new Error(
          "read postgres://oneuptime:s3cret-pass@db:5432/oneuptime\n    at Job.run",
        ),
      );
      process.exitCode = 1;
      shutdownBegins();
      await settle();

      const boot: ProcessBootRecord = valkey.boots()[0]!;

      expect(boot.event).toBe(ProcessEnd.Crashed);
      expect(boot.error).toContain("read postgres://oneuptime:");
      expect(boot.error).not.toContain("s3cret-pass");
      expect(boot.error).not.toContain("Job.run");
      expect(valkey.views()).toEqual({});
    });

    test("one it lived through is not its crash: a stop after it is a stop", async () => {
      ProcessRegistry.start({ role: "worker", client: valkey });
      await settle();

      throwUncaught(new Error("read ECONNRESET"));
      shutdownBegins();
      await settle();

      expect(valkey.boots()[0]).toMatchObject({
        event: ProcessEnd.Stopped,
        error: null,
      });
    });

    test("a failing exit long after it, as for an unhandled rejection, is a crash with no line of its", async () => {
      ProcessRegistry.start({ role: "worker", client: valkey });
      await settle();

      throwUncaught(new Error("read ECONNRESET"));

      const thrownAt: number = Date.now();

      jest.spyOn(Date, "now").mockReturnValue(thrownAt + 60 * 1000);
      process.exitCode = 1;
      shutdownBegins();
      await settle();

      expect(valkey.boots()[0]).toMatchObject({
        event: ProcessEnd.Crashed,
        error: null,
      });
    });
  });
});

describe("a boot that fails", () => {
  test("is recorded with its error's first line, redacted as a log line is", async () => {
    await ProcessRegistry.recordFailedStart({
      role: "all",
      error: new Error(
        "connect ECONNREFUSED postgres://oneuptime:s3cret-pass@db:5432/oneuptime\n    at TCPConnectWrap.afterConnect",
      ),
      client: valkey,
    });

    const boot: ProcessBootRecord = valkey.boots()[0]!;

    expect(boot.event).toBe(ProcessEnd.FailedToStart);
    expect(boot.hostname).toBe("oneuptime-app-1");
    expect(boot.error).toContain("connect ECONNREFUSED postgres://oneuptime:");
    expect(boot.error).not.toContain("s3cret-pass");
    expect(boot.error).not.toContain("TCPConnectWrap");
  });

  test("before Valkey connected, it tries a connection of its own, briefly, and never throws", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    jest.spyOn(Redis, "getRedisOptions").mockReturnValue({
      host: "127.0.0.1",
      // Nothing listens here: refused at once.
      port: 1,
      lazyConnect: true,
    });

    const startedAt: number = Date.now();

    await expect(
      ProcessRegistry.recordFailedStart({
        role: "all",
        error: new Error("ClickHouse: Authentication failed"),
      }),
    ).resolves.toBeUndefined();
    expect(Date.now() - startedAt).toBeLessThan(FATAL_END_TIMEOUT_MS + 1000);
  });

  test("with Valkey failing, nothing is written and nothing throws", async () => {
    valkey.mode = "fails";

    await expect(
      ProcessRegistry.recordFailedStart({
        role: "all",
        error: "boom",
        client: valkey,
      }),
    ).resolves.toBeUndefined();
  });
});

describe("OneUptime Health reads every process", () => {
  test("with its own view taken live, and views no process rewrote for an hour forgotten", async () => {
    ProcessRegistry.start({ role: "all", client: valkey });
    await settle();

    await valkey.hset(
      PROCESS_VIEWS_KEY,
      "oneuptime-worker-1|worker",
      JSON.stringify(
        predecessor({
          bootId: "worker-1",
          hostname: "oneuptime-worker-1",
          role: "worker",
          reportedAt: new Date().toISOString(),
        }),
      ),
    );
    await valkey.hset(
      PROCESS_VIEWS_KEY,
      "oneuptime-worker-0|worker",
      JSON.stringify(
        predecessor({
          bootId: "worker-0",
          hostname: "oneuptime-worker-0",
          role: "worker",
          reportedAt: new Date(
            Date.now() - PROCESS_VIEW_KEPT_FOR_MS - 60 * 1000,
          ).toISOString(),
        }),
      ),
    );
    await valkey.hset(PROCESS_VIEWS_KEY, "garbage", "{not json");

    const fleet: ProcessFleet | null = await ProcessRegistry.read({
      installKind: "kubernetes",
    });
    await settle();

    expect(fleet).not.toBe(null);
    expect(fleet!.installKind).toBe("kubernetes");
    expect(
      fleet!.running.map((process: ProcessView): string => {
        return `${process.role} ${process.hostname}`;
      }),
    ).toEqual(["all oneuptime-app-1", "worker oneuptime-worker-1"]);
    expect(valkey.deleted.sort()).toEqual(
      ["garbage", "oneuptime-worker-0|worker"].sort(),
    );
  });

  test("answers null when Valkey fails, hangs, or is not connected", async () => {
    valkey.mode = "fails";
    expect(await ProcessRegistry.read({ client: valkey })).toBe(null);

    valkey.mode = "hangs";
    expect(await ProcessRegistry.read({ client: valkey })).toBe(null);

    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    expect(await ProcessRegistry.read()).toBe(null);
  });

  test("a Valkey that hangs never holds a report up", async () => {
    ProcessRegistry.start({ role: "all", client: valkey });
    await settle();

    valkey.mode = "hangs";

    const startedAt: number = Date.now();

    await expect(ProcessRegistry.report()).resolves.toBeUndefined();
    expect(Date.now() - startedAt).toBeLessThan(3000);
  });
});

describe("what a process publishes", () => {
  test("is who it is and how it runs: nothing from its environment", async () => {
    process.env["ENCRYPTION_SECRET"] = "a-secret-that-must-never-leave";

    try {
      ProcessRegistry.start({ role: "all", client: valkey });
      await settle();

      const written: string = [
        ...Array.from(valkey.hashes.get(PROCESS_VIEWS_KEY)?.values() || []),
        ...(valkey.lists.get(PROCESS_BOOTS_KEY) || []),
      ].join("\n");

      expect(written).not.toContain("a-secret-that-must-never-leave");
      expect(
        Object.keys(valkey.views()["oneuptime-app-1|all"]!).sort(),
      ).toEqual([
        "bootId",
        "build",
        "config",
        "heapLimitBytes",
        "heapUsedBytes",
        "hostname",
        "longestGcPauseMs",
        "memoryLimitBytes",
        "reportedAt",
        "role",
        "rssBytes",
        "samples",
        "startedAt",
        "version",
      ]);
    } finally {
      delete process.env["ENCRYPTION_SECRET"];
    }
  });
});

/*
 * WHAT A PROCESS SAYS OF ITS SETTINGS (#12772): the runtime checks OneUptime
 * Health once made of the one process that answered, and a fingerprint of
 * each setting every process must share - so a pod with another
 * ENCRYPTION_SECRET is told apart without the secret, or an unkeyed hash of
 * it, ever leaving its process.
 */
describe("what a process says of its settings", () => {
  const SECRETS: Array<string> = [
    "a-secret-that-must-never-leave",
    "another-cluster-key-0123456789abcdef",
  ];

  afterEach(() => {
    delete process.env["ENCRYPTION_SECRET"];
    delete process.env["ONEUPTIME_SECRET"];
    delete process.env["NODE_TLS_REJECT_UNAUTHORIZED"];
    clearEnvironmentConfigWarnings();
  });

  test("the published entry holds no secret value, and no unkeyed hash of one", async () => {
    process.env["ENCRYPTION_SECRET"] = SECRETS[0];
    process.env["ONEUPTIME_SECRET"] = SECRETS[1];

    ProcessRegistry.start({ role: "worker", client: valkey });
    await settle();

    const published: string = valkey.hashes
      .get(PROCESS_VIEWS_KEY)!
      .get("oneuptime-app-1|worker")!;
    const view: ProcessView = JSON.parse(published) as ProcessView;

    // Every shared setting has a fingerprint: 64 bits, in hex.
    expect(Object.keys(view.config!.fingerprints).sort()).toEqual(
      Object.keys(PROCESS_COMPARED_SETTINGS).sort(),
    );

    for (const fingerprint of Object.values(view.config!.fingerprints)) {
      expect(fingerprint).toMatch(/^[0-9a-f]{16}$/);
    }

    for (const secret of SECRETS) {
      const forbidden: Array<string> = [secret];

      // No plain hash of it, whole or cut to a fingerprint's length...
      for (const algorithm of ["md5", "sha1", "sha256", "sha512"]) {
        for (const encoding of ["hex", "base64", "base64url"] as const) {
          const digest: string = crypto
            .createHash(algorithm)
            .update(secret)
            .digest(encoding);

          forbidden.push(digest, digest.slice(0, 16));
        }
      }

      // ...nor a hash of it keyed with what anyone can read: the fixed text.
      for (const name of ["ENCRYPTION_SECRET", "ONEUPTIME_SECRET"]) {
        const publicKeyed: string = crypto
          .createHmac("sha256", `${SETTINGS_FINGERPRINT_CONTEXT}${name}`)
          .update(secret)
          .digest("hex");

        forbidden.push(publicKeyed, publicKeyed.slice(0, 16));
      }

      for (const text of forbidden) {
        expect({ secret, text, isPublished: published.includes(text) }).toEqual(
          { secret, text, isPublished: false },
        );
      }
    }

    // Yet the same secret is the same fingerprint in every process.
    expect(view.config!.fingerprints["ENCRYPTION_SECRET"]).toBe(
      getSettingsFingerprints({
        ENCRYPTION_SECRET: SECRETS[0],
        ONEUPTIME_SECRET: SECRETS[1],
      })["ENCRYPTION_SECRET"],
    );
  });

  test("another ENCRYPTION_SECRET is another fingerprint, and only that one", () => {
    const one: Record<string, string> = getSettingsFingerprints({
      ENCRYPTION_SECRET: SECRETS[0],
      ONEUPTIME_SECRET: SECRETS[1],
      HOST: "oneuptime.example.com",
    });
    const other: Record<string, string> = getSettingsFingerprints({
      ENCRYPTION_SECRET: "a-different-key",
      ONEUPTIME_SECRET: SECRETS[1],
      HOST: "oneuptime.example.com",
    });

    expect(
      Object.keys(one).filter((name: string): boolean => {
        return one[name] !== other[name];
      }),
    ).toEqual(["ENCRYPTION_SECRET"]);
  });

  test("a setting left unset and one set to its default agree", () => {
    expect(getSettingsFingerprints({})).toEqual(
      getSettingsFingerprints({
        ENCRYPTION_SECRET: "secret",
        DATABASE_NAME: "oneuptimedb",
        CLICKHOUSE_DATABASE: "oneuptime",
        HTTP_PROTOCOL: "http",
      }),
    );
    expect(
      getSettingsFingerprints({ HTTP_PROTOCOL: "https" })["HTTP_PROTOCOL"],
    ).not.toBe(getSettingsFingerprints({})["HTTP_PROTOCOL"]);
  });

  test("its runtime checks, and a setting it found invalid, by name only, in its next report", async () => {
    process.env["NODE_TLS_REJECT_UNAUTHORIZED"] = "0";

    ProcessRegistry.start({ role: "worker", client: valkey });
    await settle();

    // A setting read after the process started, as worker.extraEnv sets it.
    parseIntEnvVar("DATABASE_MAX_OPEN_CONNECTIONS", 10, {
      env: { DATABASE_MAX_OPEN_CONNECTIONS: "30s" },
      logWarning: false,
    });
    await ProcessRegistry.report();

    const published: string = valkey.hashes
      .get(PROCESS_VIEWS_KEY)!
      .get("oneuptime-app-1|worker")!;
    const view: ProcessView = JSON.parse(published) as ProcessView;

    expect(view.config).toMatchObject({
      isTlsVerifyDisabled: true,
      invalidEnvVars: ["DATABASE_MAX_OPEN_CONNECTIONS"],
    });
    // Its name, never its value.
    expect(published).not.toContain("30s");
  });
});
