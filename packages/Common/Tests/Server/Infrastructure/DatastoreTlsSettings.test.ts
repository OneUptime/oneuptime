import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { RedisOptions } from "ioredis";
import type { PostgresConnectionTarget } from "../../../Server/Infrastructure/Postgres/PostgresAdminConnection";
import DatastoreFailures, {
  Datastore,
  DatastoreFailureKind,
} from "../../../Server/Infrastructure/DatastoreFailure";

/*
 * TLS TO A POSTGRESQL, CLICKHOUSE OR VALKEY OF YOUR OWN, TURNED ON BY ONE
 * SETTING (#12856).
 *
 * TLS used to be on only when a CA (or a client certificate and key) was
 * given: DATABASE_SSL_CA, CLICKHOUSE_TLS_CA, VALKEY_TLS_CA. A managed database
 * whose certificate a public CA signs needs none, and the Helm chart's
 * `tls.enabled: true` with no CA gave the pods no setting at all, so they
 * connected in plaintext, or failed where the server requires TLS.
 * DATABASE_SSL_ENABLED, CLICKHOUSE_TLS_ENABLED and VALKEY_TLS_ENABLED turn it
 * on by themselves, and the server's certificate is then checked against the
 * public CAs Node.js trusts.
 *
 * PostgreSQL's certificate is checked with DATABASE_SSL_REJECT_UNAUTHORIZED
 * true. Unset, it is checked when no CA, certificate or key is given, and
 * not when one is, as before: a CA given without the check still encrypts,
 * unchecked, and OneUptime Health warns of it.
 *
 * EnvironmentConfig reads process.env as it loads, so every case sets the
 * environment, resets the module registry and loads the modules afresh.
 */

interface EnvironmentConfigShape {
  DatabaseSslEnabled: boolean;
  DatabaseRejectUnauthorized: boolean;
  ShouldDatabaseSslEnable: boolean;
  ClickhouseTlsEnabled: boolean;
  ShouldClickhouseSslEnable: boolean;
  RedisTlsEnabled: boolean;
  ShouldRedisTlsEnable: boolean;
}

interface ClickhouseConfigShape {
  dataSourceOptions: {
    url?: string | URL | undefined;
    tls?:
      | {
          ca_cert: Buffer;
          cert?: Buffer | undefined;
          key?: Buffer | undefined;
        }
      | undefined;
  };
}

// The app's pool, as TypeORM is given it.
interface DataSourceOptionsShape {
  ssl?: unknown;
  replication?: {
    master: { ssl?: unknown };
    slaves: Array<{ ssl?: unknown }>;
  };
}

const MANAGED_KEYS: Array<string> = [
  "DATABASE_HOST",
  "DATABASE_SSL_CA",
  "DATABASE_SSL_CERT",
  "DATABASE_SSL_KEY",
  "DATABASE_SSL_ENABLED",
  "DATABASE_SSL_REJECT_UNAUTHORIZED",
  "DATABASE_READ_REPLICA_HOST",
  "CLICKHOUSE_HOST",
  "CLICKHOUSE_PORT",
  "CLICKHOUSE_IS_HOST_HTTPS",
  "CLICKHOUSE_TLS_CA",
  "CLICKHOUSE_TLS_CERT",
  "CLICKHOUSE_TLS_KEY",
  "CLICKHOUSE_TLS_ENABLED",
  "CLICKHOUSE_READ_HOST",
  ...[
    "TLS_CA",
    "TLS_CERT",
    "TLS_KEY",
    "TLS_ENABLED",
    "TLS_SENTINEL_MODE",
    "SENTINELS",
  ].flatMap((suffix: string) => {
    return [`VALKEY_${suffix}`, `REDIS_${suffix}`];
  }),
];

const CA: string =
  "-----BEGIN CERTIFICATE-----\nca\n-----END CERTIFICATE-----\n";
const CERT: string =
  "-----BEGIN CERTIFICATE-----\nclient\n-----END CERTIFICATE-----\n";
const KEY: string =
  "-----BEGIN PRIVATE KEY-----\nkey\n-----END PRIVATE KEY-----\n";

const originalEnv: NodeJS.ProcessEnv = { ...process.env };

function setEnvironment(overrides: Record<string, string | undefined>): void {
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
}

async function loadConfig(
  overrides: Record<string, string | undefined>,
): Promise<EnvironmentConfigShape> {
  setEnvironment(overrides);

  return (await import(
    "../../../Server/EnvironmentConfig"
  )) as unknown as EnvironmentConfigShape;
}

// The TLS settings of the connections OneUptime opens to PostgreSQL itself.
async function loadPostgresTarget(
  overrides: Record<string, string | undefined>,
): Promise<PostgresConnectionTarget> {
  setEnvironment(overrides);

  const mod: {
    default: { getAppTarget: () => PostgresConnectionTarget };
  } = (await import(
    "../../../Server/Infrastructure/Postgres/PostgresAdminConnection"
  )) as unknown as {
    default: { getAppTarget: () => PostgresConnectionTarget };
  };

  return mod.default.getAppTarget();
}

async function loadClickhouseConfig(
  overrides: Record<string, string | undefined>,
): Promise<ClickhouseConfigShape> {
  setEnvironment(overrides);

  return (await import(
    "../../../Server/Infrastructure/ClickhouseConfig"
  )) as unknown as ClickhouseConfigShape;
}

async function loadRedisOptions(
  overrides: Record<string, string | undefined>,
): Promise<RedisOptions> {
  setEnvironment(overrides);

  const mod: { default: { getRedisOptions: () => RedisOptions } } =
    (await import("../../../Server/Infrastructure/Redis")) as unknown as {
      default: { getRedisOptions: () => RedisOptions };
    };

  return mod.default.getRedisOptions();
}

afterEach(() => {
  process.env = { ...originalEnv };
  jest.resetModules();
});

describe("PostgreSQL: DATABASE_SSL_*", () => {
  test("no TLS setting: plaintext, as before", async () => {
    const config: EnvironmentConfigShape = await loadConfig({});

    expect(config.DatabaseSslEnabled).toBe(false);
    expect(config.ShouldDatabaseSslEnable).toBe(false);
    expect((await loadPostgresTarget({})).ssl).toBeUndefined();

    // Only "true" turns it on.
    for (const value of ["", "false", "1", "yes"]) {
      expect(
        (await loadConfig({ DATABASE_SSL_ENABLED: value }))
          .ShouldDatabaseSslEnable,
      ).toBe(false);
    }
  });

  test("DATABASE_SSL_ENABLED alone: TLS, the certificate checked against the public CAs", async () => {
    const config: EnvironmentConfigShape = await loadConfig({
      DATABASE_SSL_ENABLED: "true",
    });

    expect(config.DatabaseSslEnabled).toBe(true);
    expect(config.ShouldDatabaseSslEnable).toBe(true);
    expect(config.DatabaseRejectUnauthorized).toBe(true);

    // No CA: node-postgres checks it against the CAs Node.js trusts.
    expect(
      (await loadPostgresTarget({ DATABASE_SSL_ENABLED: "true" })).ssl,
    ).toEqual({
      rejectUnauthorized: true,
      ca: undefined,
      key: undefined,
      cert: undefined,
    });
  });

  test("a CA, or a client certificate and key, with DATABASE_SSL_REJECT_UNAUTHORIZED unset: TLS without the check, as before", async () => {
    for (const settings of [
      { DATABASE_SSL_CA: CA },
      { DATABASE_SSL_CERT: CERT, DATABASE_SSL_KEY: KEY },
      { DATABASE_SSL_CA: CA, DATABASE_SSL_ENABLED: "true" },
      { DATABASE_SSL_CA: CA, DATABASE_SSL_REJECT_UNAUTHORIZED: "" },
    ]) {
      const config: EnvironmentConfigShape = await loadConfig(settings);

      expect({ settings, tls: config.ShouldDatabaseSslEnable }).toEqual({
        settings,
        tls: true,
      });
      expect({ settings, checked: config.DatabaseRejectUnauthorized }).toEqual({
        settings,
        checked: false,
      });
    }
  });

  test("DATABASE_SSL_REJECT_UNAUTHORIZED=true: checked against the CA given", async () => {
    expect(
      (
        await loadPostgresTarget({
          DATABASE_SSL_CA: CA,
          DATABASE_SSL_CERT: CERT,
          DATABASE_SSL_KEY: KEY,
          DATABASE_SSL_REJECT_UNAUTHORIZED: "true",
        })
      ).ssl,
    ).toEqual({ rejectUnauthorized: true, ca: CA, key: KEY, cert: CERT });
  });

  test("DATABASE_SSL_REJECT_UNAUTHORIZED=false: not checked, even with no CA", async () => {
    // config.example.env's own value, kept: Docker Compose installs had it.
    const config: EnvironmentConfigShape = await loadConfig({
      DATABASE_SSL_ENABLED: "true",
      DATABASE_SSL_REJECT_UNAUTHORIZED: "false",
    });

    expect(config.ShouldDatabaseSslEnable).toBe(true);
    expect(config.DatabaseRejectUnauthorized).toBe(false);
  });

  test("the app's own pool gets the same TLS, each server's checked for the address connected to", async () => {
    setEnvironment({
      DATABASE_SSL_ENABLED: "true",
      DATABASE_HOST: "10.0.0.5",
      DATABASE_READ_REPLICA_HOST: "replica.db.internal",
    });

    const options: DataSourceOptionsShape = (
      (await import(
        "../../../Server/Infrastructure/Postgres/DataSourceOptions"
      )) as unknown as { default: DataSourceOptionsShape }
    ).default;

    const checked: Record<string, unknown> = {
      rejectUnauthorized: true,
      ca: undefined,
      key: undefined,
      cert: undefined,
    };

    // At an IP address, Node.js checks the certificate for it, not "localhost".
    expect(options.ssl).toEqual({ ...checked, host: "10.0.0.5" });
    expect(options.replication?.master.ssl).toEqual({
      ...checked,
      host: "10.0.0.5",
    });
    // By a host name, which node-postgres names the server by.
    expect(options.replication?.slaves[0]?.ssl).toEqual(checked);
  });

  test("OneUptime's own connections to the server are checked for its address too", async () => {
    expect(
      (
        await loadPostgresTarget({
          DATABASE_SSL_ENABLED: "true",
          DATABASE_HOST: "10.0.0.5",
        })
      ).ssl,
    ).toEqual({
      rejectUnauthorized: true,
      ca: undefined,
      key: undefined,
      cert: undefined,
      host: "10.0.0.5",
    });
  });
});

describe("ClickHouse: CLICKHOUSE_TLS_*", () => {
  const HOST: Record<string, string> = {
    CLICKHOUSE_HOST: "clickhouse.example.com",
    CLICKHOUSE_PORT: "8443",
  };

  test("no TLS setting: HTTP, as before", async () => {
    const config: ClickhouseConfigShape = await loadClickhouseConfig(HOST);

    expect(String(config.dataSourceOptions.url)).toBe(
      "http://clickhouse.example.com:8443",
    );
    expect(config.dataSourceOptions.tls).toBeUndefined();
  });

  test("CLICKHOUSE_TLS_ENABLED alone: HTTPS, the certificate checked against the public CAs", async () => {
    const config: EnvironmentConfigShape = await loadConfig({
      CLICKHOUSE_TLS_ENABLED: "true",
    });

    expect(config.ClickhouseTlsEnabled).toBe(true);
    expect(config.ShouldClickhouseSslEnable).toBe(true);

    const clickhouse: ClickhouseConfigShape = await loadClickhouseConfig({
      ...HOST,
      CLICKHOUSE_TLS_ENABLED: "true",
    });

    expect(String(clickhouse.dataSourceOptions.url)).toBe(
      "https://clickhouse.example.com:8443",
    );
    // No CA of its own: @clickhouse/client uses the CAs Node.js trusts.
    expect(clickhouse.dataSourceOptions.tls).toBeUndefined();
  });

  test("a CA with CLICKHOUSE_IS_HOST_HTTPS unset: HTTPS with the CA, where it went over HTTP and the CA was unused", async () => {
    const clickhouse: ClickhouseConfigShape = await loadClickhouseConfig({
      ...HOST,
      CLICKHOUSE_TLS_CA: CA,
    });

    expect(String(clickhouse.dataSourceOptions.url)).toBe(
      "https://clickhouse.example.com:8443",
    );
    expect(clickhouse.dataSourceOptions.tls).toEqual({
      ca_cert: Buffer.from(CA),
    });
  });
});

describe("Valkey: VALKEY_TLS_*", () => {
  test("no TLS setting: plaintext, as before", async () => {
    expect((await loadConfig({})).ShouldRedisTlsEnable).toBe(false);
    expect((await loadRedisOptions({})).tls).toBeUndefined();
  });

  test("VALKEY_TLS_ENABLED alone, or its old REDIS_ name: TLS, the certificate checked against the public CAs", async () => {
    for (const name of ["VALKEY_TLS_ENABLED", "REDIS_TLS_ENABLED"]) {
      const config: EnvironmentConfigShape = await loadConfig({
        [name]: "true",
      });

      expect({ name, enabled: config.RedisTlsEnabled }).toEqual({
        name,
        enabled: true,
      });
      expect({ name, tls: config.ShouldRedisTlsEnable }).toEqual({
        name,
        tls: true,
      });

      // ioredis checks the certificate unless told not to.
      expect((await loadRedisOptions({ [name]: "true" })).tls).toEqual({
        ca: undefined,
        cert: undefined,
        key: undefined,
      });
    }
  });

  /*
   * Read as every switch is (parseBooleanEnvVar): True turned neither on
   * while each was compared with "true" as written.
   */
  test("VALKEY_TLS_ENABLED and CLICKHOUSE_TLS_ENABLED read true and false in any case", async () => {
    const cases: Array<[string, boolean]> = [
      ["True", true],
      ["TRUE", true],
      ["False", false],
    ];

    for (const [value, enabled] of cases) {
      const config: EnvironmentConfigShape = await loadConfig({
        VALKEY_TLS_ENABLED: value,
        CLICKHOUSE_TLS_ENABLED: value,
      });

      expect({
        value,
        valkey: config.RedisTlsEnabled,
        clickhouse: config.ClickhouseTlsEnabled,
      }).toEqual({ value, valkey: enabled, clickhouse: enabled });
    }
  });
});

/*
 * When TLS fails, the line each round of a connection logs (DatastoreWait,
 * #12920) says which settings to check: the one that turns TLS on by itself
 * is among them.
 */
describe("a TLS failure's hint", () => {
  test("names the setting that turns TLS on, beside the CA", () => {
    expect({
      postgres: DatastoreFailures.getHint(
        Datastore.Postgres,
        DatastoreFailureKind.Tls,
      ),
      valkey: DatastoreFailures.getHint(
        Datastore.Valkey,
        DatastoreFailureKind.Tls,
      ),
      clickhouse: DatastoreFailures.getHint(
        Datastore.ClickHouse,
        DatastoreFailureKind.Tls,
      ),
    }).toEqual({
      postgres: expect.stringContaining(
        "DATABASE_SSL_ENABLED, DATABASE_SSL_CA",
      ),
      valkey: expect.stringContaining("VALKEY_TLS_ENABLED, VALKEY_TLS_CA"),
      clickhouse: expect.stringContaining(
        "CLICKHOUSE_TLS_ENABLED, CLICKHOUSE_TLS_CA",
      ),
    });
  });
});
