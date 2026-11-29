import { describe, expect, jest, test } from "@jest/globals";
import { PostgresConnectionOptions } from "typeorm/driver/postgres/PostgresConnectionOptions";
import { postgresReplicationOptions } from "../../../../Server/Infrastructure/Postgres/DataSourceOptions";
import SchemaMigrationRunner from "../../../../Server/Infrastructure/Postgres/SchemaMigrationRunner";

/*
 * Optional PostgreSQL read-replica configuration (#11747).
 *
 * When DATABASE_READ_REPLICA_HOST is unset or blank, DataSourceOptions stays
 * on the exact single-primary shape (no `replication` property). When set,
 * TypeORM opens a standby pool alongside the primary with `defaultMode:
 * "master"` so writes and read-after-write queries keep using the primary
 * while opt-in reads (`useReadReplica: true`) route to the replica. Schema
 * migrations always strip `replication` so they never open a standby pool.
 */

function withEnv(
  env: Record<string, string | undefined>,
  load: () => void,
): void {
  jest.isolateModules(() => {
    const previous: Record<string, string | undefined> = {};

    for (const [key, value] of Object.entries(env)) {
      previous[key] = process.env[key];
      if (value === undefined) {
        delete process.env[key];
      } else {
        process.env[key] = value;
      }
    }

    try {
      load();
    } finally {
      for (const [key, value] of Object.entries(previous)) {
        if (value === undefined) {
          delete process.env[key];
        } else {
          process.env[key] = value;
        }
      }
    }
  });
}

function loadDataSourceOptions(
  env: Record<string, string | undefined>,
): PostgresConnectionOptions {
  let loaded!: PostgresConnectionOptions;

  withEnv(env, () => {
    /* eslint-disable @typescript-eslint/no-var-requires, @typescript-eslint/no-require-imports */
    const mod: {
      default: PostgresConnectionOptions;
    } = require("../../../../Server/Infrastructure/Postgres/DataSourceOptions");
    /* eslint-enable @typescript-eslint/no-var-requires, @typescript-eslint/no-require-imports */
    loaded = mod.default;
  });

  return loaded;
}

describe("Postgres read-replica DataSourceOptions", () => {
  test("omits replication completely when DATABASE_READ_REPLICA_HOST is unset or blank", () => {
    for (const value of [undefined, "", "   "]) {
      const options: PostgresConnectionOptions = loadDataSourceOptions({
        DATABASE_HOST: "pg-primary",
        DATABASE_PORT: "5432",
        DATABASE_READ_REPLICA_HOST: value,
        DATABASE_READ_REPLICA_PORT: undefined,
      });

      expect(options.host).toBe("pg-primary");
      expect(options.port).toBe(5432);
      expect(options.replication).toBeUndefined();
      expect(Object.keys(options)).not.toContain("replication");
    }
  });

  test("wires master and slave pools with defaultMode=master when DATABASE_READ_REPLICA_HOST is set", () => {
    const options: PostgresConnectionOptions = loadDataSourceOptions({
      DATABASE_HOST: "oneuptime-postgresql-cnpg-rw",
      DATABASE_PORT: "5432",
      DATABASE_USERNAME: "postgres",
      DATABASE_PASSWORD: "secret",
      DATABASE_NAME: "oneuptimedb",
      DATABASE_READ_REPLICA_HOST: "oneuptime-postgresql-cnpg-ro",
      DATABASE_READ_REPLICA_PORT: "5433",
      DATABASE_READ_REPLICA_USERNAME: undefined,
      DATABASE_READ_REPLICA_PASSWORD: undefined,
      DATABASE_SSL_CA: undefined,
      DATABASE_SSL_CERT: undefined,
      DATABASE_SSL_KEY: undefined,
    });

    expect(options.replication).toEqual({
      defaultMode: "master",
      master: {
        host: "oneuptime-postgresql-cnpg-rw",
        port: 5432,
        username: "postgres",
        password: "secret",
        database: "oneuptimedb",
        ssl: false,
      },
      slaves: [
        {
          host: "oneuptime-postgresql-cnpg-ro",
          port: 5433,
          username: "postgres",
          password: "secret",
          database: "oneuptimedb",
          ssl: false,
        },
      ],
    });
  });

  test("defaults replica port to DATABASE_PORT and supports separate replica credentials and SSL", () => {
    const options: PostgresConnectionOptions = loadDataSourceOptions({
      DATABASE_HOST: "primary.db.internal",
      DATABASE_PORT: "6432",
      DATABASE_USERNAME: "app_rw",
      DATABASE_PASSWORD: "rw_password",
      DATABASE_NAME: "prod",
      DATABASE_READ_REPLICA_HOST: "replica.db.internal",
      DATABASE_READ_REPLICA_PORT: undefined,
      DATABASE_READ_REPLICA_USERNAME: "app_ro",
      DATABASE_READ_REPLICA_PASSWORD: "ro_password",
      DATABASE_SSL_CA:
        "-----BEGIN CERTIFICATE-----\ntest\n-----END CERTIFICATE-----",
      DATABASE_SSL_REJECT_UNAUTHORIZED: "true",
    });

    expect(options.replication?.master).toEqual({
      host: "primary.db.internal",
      port: 6432,
      username: "app_rw",
      password: "rw_password",
      database: "prod",
      ssl: {
        rejectUnauthorized: true,
        ca: "-----BEGIN CERTIFICATE-----\ntest\n-----END CERTIFICATE-----",
        key: undefined,
        cert: undefined,
      },
    });
    expect(options.replication?.slaves).toEqual([
      {
        host: "replica.db.internal",
        port: 6432,
        username: "app_ro",
        password: "ro_password",
        database: "prod",
        ssl: {
          rejectUnauthorized: true,
          ca: "-----BEGIN CERTIFICATE-----\ntest\n-----END CERTIFICATE-----",
          key: undefined,
          cert: undefined,
        },
      },
    ]);
  });

  test("postgresReplicationOptions helper returns empty object when replicaHost is null or whitespace", () => {
    expect(
      postgresReplicationOptions({
        masterHost: "primary",
        masterPort: 5432,
        replicaHost: null,
        replicaPort: 5432,
        username: "postgres",
        password: "pw",
        database: "db",
        ssl: false,
      }),
    ).toEqual({});

    expect(
      postgresReplicationOptions({
        masterHost: "primary",
        masterPort: 5432,
        replicaHost: "  ",
        replicaPort: 5432,
        username: "postgres",
        password: "pw",
        database: "db",
        ssl: false,
      }),
    ).toEqual({});
  });

  test("SchemaMigrationRunner strips replication so migrations always run against primary only", () => {
    const appOptions: PostgresConnectionOptions = loadDataSourceOptions({
      DATABASE_HOST: "pg-primary",
      DATABASE_PORT: "5432",
      DATABASE_READ_REPLICA_HOST: "pg-replica",
      DATABASE_READ_REPLICA_PORT: "5432",
    });

    expect(appOptions.replication).toBeDefined();

    const migrationOptions: PostgresConnectionOptions =
      SchemaMigrationRunner.getDataSourceOptions(
        appOptions,
      ) as PostgresConnectionOptions;

    expect(migrationOptions.replication).toBeUndefined();
    expect(Object.keys(migrationOptions)).not.toContain("replication");
    expect(migrationOptions.host).toBe("pg-primary");
    expect(migrationOptions.port).toBe(5432);
  });
});
