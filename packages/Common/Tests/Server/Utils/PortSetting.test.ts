import PortSetting, {
  PortSettingReading,
  PortSettingValue,
  PortSettingWarning,
} from "../../../Server/Utils/PortSetting";
import { describe, expect, test } from "@jest/globals";

/*
 * HOW A PORT SETTING IS READ (#12961, #1720).
 *
 * Kubernetes gives every pod REDIS_PORT=tcp://<address>:<port> for a Service
 * called redis in its namespace, under the name of OneUptime's setting. A
 * probe there stopped at start with "Invalid number: NaN". Now such a value
 * is ignored with a warning naming the variable and the Service, and a value
 * that is a port reads as Port always read it.
 */

const NO_ENV: Record<string, string | undefined> = {};

// The values of `envVars`, in their order, as the caller reads them from env.
function valuesOf(
  env: Record<string, string | undefined>,
  envVars: Array<string>,
): Array<PortSettingValue> {
  return envVars.map((envVar: string): PortSettingValue => {
    return { envVar, rawValue: env[envVar] };
  });
}

function read(
  env: Record<string, string | undefined>,
  envVars: Array<string> = ["REDIS_PORT"],
  defaultValue: number = 6379,
): PortSettingReading<number> {
  return PortSetting.read({ values: valuesOf(env, envVars), defaultValue });
}

describe("a port", () => {
  test.each([
    ["6379", 6379],
    [" 6380 ", 6380],
    ["1", 1],
    ["65535", 65535],
    // What Port has always read: Number.parseInt's leading whole number.
    ["8123.0", 8123],
    ["9000abc", 9000],
  ])("%p is port %p, with no warning", (value: string, port: number) => {
    const reading: PortSettingReading<number> = read({ REDIS_PORT: value });

    expect(reading.port).toBe(port);
    expect(reading.warnings).toEqual([]);
  });

  test("unset or empty is the default, with no warning", () => {
    expect(read(NO_ENV)).toEqual({ port: 6379, warnings: [] });
    expect(read({ REDIS_PORT: "" })).toEqual({ port: 6379, warnings: [] });
    expect(read({ REDIS_PORT: "   " })).toEqual({ port: 6379, warnings: [] });
  });
});

describe("a Kubernetes service-link value", () => {
  test("is ignored for the default, and the warning names the variable and the Service", () => {
    const reading: PortSettingReading<number> = read({
      REDIS_PORT: "tcp://10.0.0.1:6380",
    });

    expect(reading.port).toBe(6379);
    expect(reading.warnings).toHaveLength(1);

    const warning: PortSettingWarning = reading.warnings[0]!;

    expect(warning).toMatchObject({
      envVar: "REDIS_PORT",
      rawValue: "tcp://10.0.0.1:6380",
      fallbackValue: 6379,
      reason:
        "a Kubernetes service-link value for a Service named redis, not a port",
    });
    expect(warning.message).toBe(
      'Ignoring REDIS_PORT="tcp://10.0.0.1:6380": it is not a port but the address of a Service named redis, which Kubernetes gives every pod in its namespace (a service link). Using the default 6379. Set enableServiceLinks: false on the pod so Kubernetes does not set it, or set REDIS_PORT to a port number.',
    );
    // One line, as every other warning at startup.
    expect(warning.message).not.toContain("\n");
  });

  test.each([
    "tcp://10.96.12.7:6379",
    "udp://10.96.12.7:53",
    "sctp://10.96.12.7:9999",
    "TCP://10.96.12.7:6379",
    "tcp://[fd00:10:96::1]:6379",
    " tcp://10.96.12.7:6379 ",
  ])("%p is a service-link value", (value: string) => {
    expect(PortSetting.isServiceLinkValue(value)).toBe(true);
    expect(PortSetting.readPort(value)).toBeNull();
  });

  test.each(["6379", "redis:6379", "http://10.0.0.1:6379", "tcp://10.0.0.1"])(
    "%p is not",
    (value: string) => {
      expect(PortSetting.isServiceLinkValue(value)).toBe(false);
    },
  );

  test.each([
    ["REDIS_PORT", "redis"],
    ["VALKEY_QUEUE_PORT", "valkey-queue"],
    ["DATABASE_READ_REPLICA_PORT", "database-read-replica"],
    ["CLICKHOUSE_PORT", "clickhouse"],
  ])(
    "%p is named after a Service called %p",
    (envVar: string, name: string) => {
      expect(PortSetting.getServiceName(envVar)).toBe(name);
    },
  );
});

describe("a value that is not a port", () => {
  test.each(["abc", "0", "-1", "65536", "99999999"])(
    "%p is ignored for the default, with a warning",
    (value: string) => {
      const reading: PortSettingReading<number> = read(
        {
          DATABASE_PORT: value,
        },
        ["DATABASE_PORT"],
        5432,
      );

      expect(reading.port).toBe(5432);
      expect(reading.warnings).toEqual([
        {
          envVar: "DATABASE_PORT",
          rawValue: value,
          fallbackValue: 5432,
          reason: "expected a port number from 1 to 65535",
          message: `Invalid environment variable DATABASE_PORT="${value}" (expected a port number from 1 to 65535). Using the default 5432 instead.`,
        },
      ]);
    },
  );
});

describe("a setting read under two names", () => {
  const NAMES: Array<string> = ["VALKEY_PORT", "REDIS_PORT"];

  test("the first name that holds a port wins, as getCacheEnvVar's order", () => {
    expect(read({ VALKEY_PORT: "6380", REDIS_PORT: "6381" }, NAMES).port).toBe(
      6380,
    );
    expect(read({ REDIS_PORT: "6381" }, NAMES).port).toBe(6381);
  });

  test("a service-link value under the first name does not hide the port the second holds", () => {
    const reading: PortSettingReading<number> = read(
      { VALKEY_PORT: "tcp://10.0.0.1:6379", REDIS_PORT: "6381" },
      NAMES,
    );

    expect(reading.port).toBe(6381);
    expect(reading.warnings).toHaveLength(1);
    expect(reading.warnings[0]).toMatchObject({
      envVar: "VALKEY_PORT",
      fallbackValue: 6381,
    });
    expect(reading.warnings[0]!.message).toContain("a Service named valkey");
    expect(reading.warnings[0]!.message).toContain("Using REDIS_PORT=6381.");
  });

  test("both service-link values: the default, and a warning for each", () => {
    const reading: PortSettingReading<number> = read(
      {
        VALKEY_PORT: "tcp://10.0.0.1:6379",
        REDIS_PORT: "tcp://10.0.0.2:6379",
      },
      NAMES,
    );

    expect(reading.port).toBe(6379);
    expect(
      reading.warnings.map((warning: PortSettingWarning): string => {
        return warning.envVar;
      }),
    ).toEqual(["VALKEY_PORT", "REDIS_PORT"]);
  });
});

describe("a setting with no default of its own", () => {
  test("stays unset, and the warning says what is used instead", () => {
    const reading: PortSettingReading<undefined> = PortSetting.read({
      values: valuesOf({ REDIS_QUEUE_PORT: "tcp://10.0.0.3:6379" }, [
        "VALKEY_QUEUE_PORT",
        "REDIS_QUEUE_PORT",
      ]),
      defaultValue: undefined,
      defaultDescription: "the cache's port",
    });

    expect(reading.port).toBeUndefined();
    expect(reading.warnings).toHaveLength(1);
    expect(reading.warnings[0]).toMatchObject({
      envVar: "REDIS_QUEUE_PORT",
      fallbackValue: null,
    });
    expect(reading.warnings[0]!.message).toContain("Using the cache's port.");
    expect(reading.warnings[0]!.message).toContain(
      "a Service named redis-queue",
    );
  });
});
