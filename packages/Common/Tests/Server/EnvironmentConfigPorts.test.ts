import type { SpyInstance } from "jest-mock";
import { afterEach, describe, expect, it, jest } from "@jest/globals";

/*
 * THE PORT SETTINGS, IN A NAMESPACE WITH SERVICES OF THE SAME NAMES
 * (#12961, #1720).
 *
 * For every Service in a namespace, Kubernetes gives each pod there
 * <SERVICE>_PORT=tcp://<address>:<port>. REDIS_PORT, VALKEY_PORT,
 * DATABASE_PORT, CLICKHOUSE_PORT, APP_PORT and HOME_PORT are OneUptime's
 * settings too, read when EnvironmentConfig loads - in every probe as in
 * the server - so a Service called redis beside a probe stopped it with
 * "Invalid number: NaN" before it logged anything else. Now each such value
 * is ignored, the default used, and a warning names the variable.
 *
 * EnvironmentConfig reads process.env at module load, so every case sets
 * the environment, resets the module registry and imports afresh.
 */

interface PortLike {
  toNumber: () => number;
}

interface EnvironmentConfigShape {
  RedisPort: PortLike;
  RedisQueuePort: PortLike | undefined;
  DatabasePort: PortLike;
  DatabaseReadReplicaPort: PortLike;
  ClickhousePort: PortLike;
  ClickhouseReadPort: PortLike;
  AppApiHostname: { toString: () => string };
  WorkerHostname: { toString: () => string };
  HomeHostname: { toString: () => string };
  getEnvironmentConfigWarnings: () => ReadonlyArray<{
    envVar: string;
    rawValue: string;
    fallbackValue: number | string | null;
    reason: string;
    message: string;
  }>;
}

const MANAGED_KEYS: Array<string> = [
  "VALKEY_PORT",
  "REDIS_PORT",
  "VALKEY_QUEUE_PORT",
  "REDIS_QUEUE_PORT",
  "DATABASE_PORT",
  "DATABASE_READ_REPLICA_PORT",
  "CLICKHOUSE_PORT",
  "CLICKHOUSE_READ_PORT",
  "APP_PORT",
  "HOME_PORT",
  "SERVER_APP_HOSTNAME",
  "SERVER_HOME_HOSTNAME",
];

const originalEnv: NodeJS.ProcessEnv = { ...process.env };

let warn: SpyInstance<typeof console.warn> | null = null;

async function load(
  overrides: Record<string, string | undefined>,
): Promise<EnvironmentConfigShape> {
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

  warn = jest.spyOn(console, "warn").mockImplementation((): void => {});
  jest.resetModules();

  return (await import(
    "../../Server/EnvironmentConfig"
  )) as unknown as EnvironmentConfigShape;
}

function warnedLines(): Array<string> {
  return (warn?.mock.calls || []).map((call: Array<unknown>): string => {
    return String(call[0]);
  });
}

afterEach(() => {
  warn?.mockRestore();
  warn = null;
  process.env = { ...originalEnv };
  jest.resetModules();
});

// What Kubernetes gives a pod in a namespace with these Services (#1720).
const SERVICE_LINKS: Record<string, string> = {
  REDIS_PORT: "tcp://10.0.0.1:6379",
  VALKEY_PORT: "tcp://10.0.0.2:6380",
  VALKEY_QUEUE_PORT: "tcp://10.0.0.3:6381",
  DATABASE_PORT: "tcp://10.0.0.4:3306",
  DATABASE_READ_REPLICA_PORT: "tcp://10.0.0.5:5433",
  CLICKHOUSE_PORT: "tcp://10.0.0.6:9000",
  CLICKHOUSE_READ_PORT: "tcp://10.0.0.7:9000",
  APP_PORT: "tcp://10.0.0.8:8080",
  HOME_PORT: "tcp://10.0.0.9:8080",
};

describe("a pod beside Services named like OneUptime's settings", () => {
  it("loads, with every port its default, instead of stopping with Invalid number: NaN (#1720)", async () => {
    const config: EnvironmentConfigShape = await load(SERVICE_LINKS);

    expect(config.RedisPort.toNumber()).toBe(6379);
    expect(config.RedisQueuePort).toBeUndefined();
    expect(config.DatabasePort.toNumber()).toBe(5432);
    expect(config.DatabaseReadReplicaPort.toNumber()).toBe(5432);
    expect(config.ClickhousePort.toNumber()).toBe(8123);
    expect(config.ClickhouseReadPort.toNumber()).toBe(8123);
    expect(config.AppApiHostname.toString()).toBe("localhost:80");
    expect(config.WorkerHostname.toString()).toBe("localhost:80");
    expect(config.HomeHostname.toString()).toBe("localhost:80");
  });

  it("names each variable in the log as a Kubernetes service-link value it ignored", async () => {
    await load({ REDIS_PORT: "tcp://10.0.0.1:6379" });

    const lines: Array<string> = warnedLines().filter(
      (line: string): boolean => {
        return line.includes("REDIS_PORT");
      },
    );

    expect(lines).toHaveLength(1);
    expect(lines[0]).toContain(
      'Ignoring REDIS_PORT="tcp://10.0.0.1:6379": it is not a port but the address of a Service named redis, which Kubernetes gives every pod in its namespace (a service link). Using the default 6379.',
    );
    expect(lines[0]).toContain("WARN");
  });

  it("keeps a warning for each, for OneUptime Health's environment check", async () => {
    const config: EnvironmentConfigShape = await load(SERVICE_LINKS);

    const warned: Array<string> = config
      .getEnvironmentConfigWarnings()
      .map((warning: { envVar: string }): string => {
        return warning.envVar;
      });

    expect(warned).toEqual(
      expect.arrayContaining([
        "VALKEY_PORT",
        "REDIS_PORT",
        "VALKEY_QUEUE_PORT",
        "DATABASE_PORT",
        "DATABASE_READ_REPLICA_PORT",
        "CLICKHOUSE_PORT",
        "CLICKHOUSE_READ_PORT",
        "APP_PORT",
        "HOME_PORT",
      ]),
    );
    // APP_PORT is read once for the two hostnames that use it.
    expect(
      warned.filter((name: string): boolean => {
        return name === "APP_PORT";
      }),
    ).toHaveLength(1);
  });

  it("uses the operator's REDIS_PORT when only VALKEY_PORT is a service link", async () => {
    const config: EnvironmentConfigShape = await load({
      VALKEY_PORT: "tcp://10.0.0.2:6379",
      REDIS_PORT: "6390",
    });

    expect(config.RedisPort.toNumber()).toBe(6390);
  });

  it("falls back to the primary's port for a read replica's service link", async () => {
    const config: EnvironmentConfigShape = await load({
      DATABASE_PORT: "5440",
      DATABASE_READ_REPLICA_PORT: "tcp://10.0.0.5:5433",
      CLICKHOUSE_PORT: "8124",
      CLICKHOUSE_READ_PORT: "tcp://10.0.0.7:9000",
    });

    expect(config.DatabaseReadReplicaPort.toNumber()).toBe(5440);
    expect(config.ClickhouseReadPort.toNumber()).toBe(8124);
  });
});

describe("port settings people set", () => {
  it("reads each as before", async () => {
    const config: EnvironmentConfigShape = await load({
      VALKEY_PORT: "6380",
      VALKEY_QUEUE_PORT: " 6382 ",
      DATABASE_PORT: "5433",
      DATABASE_READ_REPLICA_PORT: "5434",
      CLICKHOUSE_PORT: "8124",
      CLICKHOUSE_READ_PORT: "8125",
      APP_PORT: "3002",
      HOME_PORT: "1444",
      SERVER_APP_HOSTNAME: "app",
      SERVER_HOME_HOSTNAME: "home",
    });

    expect(config.RedisPort.toNumber()).toBe(6380);
    expect(config.RedisQueuePort?.toNumber()).toBe(6382);
    expect(config.DatabasePort.toNumber()).toBe(5433);
    expect(config.DatabaseReadReplicaPort.toNumber()).toBe(5434);
    expect(config.ClickhousePort.toNumber()).toBe(8124);
    expect(config.ClickhouseReadPort.toNumber()).toBe(8125);
    expect(config.AppApiHostname.toString()).toBe("app:3002");
    expect(config.HomeHostname.toString()).toBe("home:1444");
    expect(
      config
        .getEnvironmentConfigWarnings()
        .filter((warning: { envVar: string }): boolean => {
          return MANAGED_KEYS.includes(warning.envVar);
        }),
    ).toEqual([]);
  });

  it("leaves the read replicas and the queue on the primary's ports when unset", async () => {
    const config: EnvironmentConfigShape = await load({
      DATABASE_PORT: "5433",
      CLICKHOUSE_PORT: "8124",
    });

    expect(config.DatabaseReadReplicaPort.toNumber()).toBe(5433);
    expect(config.ClickhouseReadPort.toNumber()).toBe(8124);
    expect(config.RedisQueuePort).toBeUndefined();
  });

  it("ignores a word with a warning instead of stopping", async () => {
    const config: EnvironmentConfigShape = await load({
      CLICKHOUSE_PORT: "http",
    });

    expect(config.ClickhousePort.toNumber()).toBe(8123);
    expect(warnedLines().join("\n")).toContain(
      'Invalid environment variable CLICKHOUSE_PORT="http" (expected a port number from 1 to 65535). Using the default 8123 instead.',
    );
  });
});
