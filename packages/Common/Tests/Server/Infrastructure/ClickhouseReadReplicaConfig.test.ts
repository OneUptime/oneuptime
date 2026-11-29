import { describe, expect, test, jest, beforeEach } from "@jest/globals";
import { createClient } from "@clickhouse/client";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "../../../Server/Infrastructure/ClickhouseDatabase";
import { ClickHouseClientConfigOptions } from "../../../Server/Infrastructure/ClickhouseConfig";
import AnalyticsDatabaseService from "../../../Server/Services/AnalyticsDatabaseService";
import Log from "../../../Models/AnalyticsModels/Log";

jest.mock("@clickhouse/client", () => {
  return {
    __esModule: true,
    createClient: jest.fn(() => {
      return {
        exec: jest.fn(async () => {
          return;
        }),
        close: jest.fn(async () => {
          return;
        }),
        ping: jest.fn(async () => {
          return { success: true };
        }),
      };
    }),
    ClickHouseError: class MockClickHouseError extends Error {},
  };
});

const mockCreateClient: jest.Mock = createClient as unknown as jest.Mock;

interface LoadedConfigAndDb {
  config: {
    hasClickhouseReadReplica: boolean;
    dataSourceOptions: ClickHouseClientConfigOptions;
    readDataSourceOptions: ClickHouseClientConfigOptions;
    ingestDataSourceOptions: ClickHouseClientConfigOptions;
    migrationDataSourceOptions: ClickHouseClientConfigOptions;
  };
  db: {
    ClickhouseAppInstance: ClickhouseDatabase;
    ClickhouseIngestInstance: ClickhouseDatabase;
    ClickhouseMigrationInstance: ClickhouseDatabase;
  };
}

function withEnv<T>(
  overrides: Record<string, string | undefined>,
  fn: () => T,
): T {
  const previous: Record<string, string | undefined> = {};

  for (const [key, value] of Object.entries(overrides)) {
    previous[key] = process.env[key];
    if (value === undefined) {
      delete process.env[key];
    } else {
      process.env[key] = value;
    }
  }

  try {
    return fn();
  } finally {
    for (const [key, value] of Object.entries(previous)) {
      if (value === undefined) {
        delete process.env[key];
      } else {
        process.env[key] = value;
      }
    }
  }
}

function loadIsolated(
  env: Record<string, string | undefined>,
): LoadedConfigAndDb {
  let loaded: LoadedConfigAndDb | undefined = undefined;

  jest.isolateModules(() => {
    withEnv(env, () => {
      /* eslint-disable @typescript-eslint/no-var-requires */
      // eslint-disable-next-line @typescript-eslint/no-require-imports
      const config: LoadedConfigAndDb["config"] = require("../../../Server/Infrastructure/ClickhouseConfig");
      // eslint-disable-next-line @typescript-eslint/no-require-imports
      const db: LoadedConfigAndDb["db"] = require("../../../Server/Infrastructure/ClickhouseDatabase");
      /* eslint-enable @typescript-eslint/no-var-requires */
      loaded = { config, db };
    });
  });

  return loaded!;
}

describe("ClickHouse read-replica routing", () => {
  beforeEach(() => {
    mockCreateClient.mockClear();
  });

  test("falls back cleanly to primary CLICKHOUSE_HOST when CLICKHOUSE_READ_HOST is unset or blank", () => {
    for (const readHost of [undefined, "", "   "]) {
      const { config, db } = loadIsolated({
        CLICKHOUSE_HOST: "primary-ch",
        CLICKHOUSE_PORT: "8123",
        CLICKHOUSE_USER: "primary_user",
        CLICKHOUSE_PASSWORD: "primary_password",
        CLICKHOUSE_READ_HOST: readHost,
        CLICKHOUSE_READ_PORT: undefined,
        CLICKHOUSE_READ_USERNAME: undefined,
        CLICKHOUSE_READ_PASSWORD: undefined,
      });

      expect(config.hasClickhouseReadReplica).toBe(false);
      expect(config.readDataSourceOptions).toBe(config.dataSourceOptions);
      expect(config.readDataSourceOptions.url).toBe("http://primary-ch:8123");
      expect(config.readDataSourceOptions.username).toBe("primary_user");
      expect(config.readDataSourceOptions.password).toBe("primary_password");
      expect(
        config.readDataSourceOptions.clickhouse_settings
          ?.prefer_localhost_replica,
      ).toBeUndefined();
      expect(db.ClickhouseAppInstance.isReadReplicaDatabase()).toBe(false);
      expect(db.ClickhouseAppInstance.getDatasourceOptions()).toBe(
        config.dataSourceOptions,
      );
    }
  });

  test("routes ClickhouseAppInstance to CLICKHOUSE_READ_* with prefer_localhost_replica = 1 while ingest & migration stay on primary", () => {
    const { config, db } = loadIsolated({
      CLICKHOUSE_HOST: "primary-ch",
      CLICKHOUSE_PORT: "8123",
      CLICKHOUSE_USER: "primary_user",
      CLICKHOUSE_PASSWORD: "primary_password",
      CLICKHOUSE_READ_HOST: "replica-ch.internal",
      CLICKHOUSE_READ_PORT: "8124",
      CLICKHOUSE_READ_USERNAME: "readonly_user",
      CLICKHOUSE_READ_PASSWORD: "readonly_password",
    });

    expect(config.hasClickhouseReadReplica).toBe(true);
    expect(config.readDataSourceOptions.url).toBe(
      "http://replica-ch.internal:8124",
    );
    expect(config.readDataSourceOptions.username).toBe("readonly_user");
    expect(config.readDataSourceOptions.password).toBe("readonly_password");
    expect(config.readDataSourceOptions.clickhouse_settings).toEqual(
      expect.objectContaining({ prefer_localhost_replica: 1 }),
    );
    expect(config.readDataSourceOptions.keep_alive).toEqual(
      config.dataSourceOptions.keep_alive,
    );

    // Primary, ingest, and migration pools remain pointed at primary host.
    expect(config.dataSourceOptions.url).toBe("http://primary-ch:8123");
    expect(config.ingestDataSourceOptions.url).toBe("http://primary-ch:8123");
    expect(config.ingestDataSourceOptions.username).toBe("primary_user");
    expect(
      config.ingestDataSourceOptions.clickhouse_settings
        ?.prefer_localhost_replica,
    ).toBeUndefined();
    expect(config.migrationDataSourceOptions.url).toBe(
      "http://primary-ch:8123",
    );

    expect(db.ClickhouseAppInstance.isReadReplicaDatabase()).toBe(true);
    expect(db.ClickhouseAppInstance.getDatasourceOptions()).toBe(
      config.readDataSourceOptions,
    );
    expect(db.ClickhouseIngestInstance.isReadReplicaDatabase()).toBe(false);
    expect(db.ClickhouseMigrationInstance.isReadReplicaDatabase()).toBe(false);
  });

  test("inherits primary port, username, and password when only CLICKHOUSE_READ_HOST is configured", () => {
    const { config } = loadIsolated({
      CLICKHOUSE_HOST: "primary-ch",
      CLICKHOUSE_PORT: "9123",
      CLICKHOUSE_USER: "primary_user",
      CLICKHOUSE_PASSWORD: "primary_password",
      CLICKHOUSE_READ_HOST: "replica-ch",
      CLICKHOUSE_READ_PORT: undefined,
      CLICKHOUSE_READ_USERNAME: undefined,
      CLICKHOUSE_READ_PASSWORD: undefined,
    });

    expect(config.hasClickhouseReadReplica).toBe(true);
    expect(config.readDataSourceOptions.url).toBe("http://replica-ch:9123");
    expect(config.readDataSourceOptions.username).toBe("primary_user");
    expect(config.readDataSourceOptions.password).toBe("primary_password");
    expect(
      config.readDataSourceOptions.clickhouse_settings
        ?.prefer_localhost_replica,
    ).toBe(1);
  });

  test("read-replica connect() skips CREATE DATABASE bootstrap so read-only users can connect", async () => {
    const replicaOptions: ClickHouseClientConfigOptions = {
      url: "http://replica-ch:8123",
      username: "readonly",
      password: "secret",
      database: "oneuptime",
      clickhouse_settings: { prefer_localhost_replica: 1 },
    };
    const replicaDb: ClickhouseDatabase = new ClickhouseDatabase(
      replicaOptions,
      { isReadReplica: true },
    );

    await replicaDb.connect(replicaOptions);

    // Only the pool client is created — no bootstrap `default` CREATE DATABASE client.
    expect(mockCreateClient).toHaveBeenCalledTimes(1);
    expect(mockCreateClient.mock.calls[0]![0]).toBe(replicaOptions);

    await replicaDb.disconnect();
  });

  test("AnalyticsDatabaseService sends reads to read replica and write commands to primary ingest pool", async () => {
    const readQueryMock: ReturnType<typeof jest.fn> = jest.fn(async () => {
      return {
        json: async () => {
          return { data: [] };
        },
        text: async () => {
          return '{"data": []}';
        },
      };
    });
    const readCommandMock: ReturnType<typeof jest.fn> = jest.fn(async () => {
      return { query_id: "read-cmd" };
    });
    const ingestCommandMock: ReturnType<typeof jest.fn> = jest.fn(async () => {
      return { query_id: "ingest-cmd" };
    });

    const readDb: ClickhouseDatabase = new ClickhouseDatabase(
      { url: "http://replica:8123", database: "oneuptime" },
      { isReadReplica: true },
    );
    const ingestDb: ClickhouseDatabase = new ClickhouseDatabase({
      url: "http://primary:8123",
      database: "oneuptime",
    });

    jest.spyOn(readDb, "getDataSource").mockReturnValue({
      query: readQueryMock,
      command: readCommandMock,
    } as unknown as ClickhouseClient);
    jest.spyOn(ingestDb, "getDataSource").mockReturnValue({
      command: ingestCommandMock,
    } as unknown as ClickhouseClient);

    const service: AnalyticsDatabaseService<Log> =
      new AnalyticsDatabaseService<Log>({
        modelType: Log,
        database: readDb,
        ingestDatabase: ingestDb,
      });

    await service.executeQuery("SELECT 1");
    expect(readQueryMock).toHaveBeenCalledTimes(1);

    await service.execute("ALTER TABLE oneuptime.LogItemV3 DELETE WHERE 1 = 0");
    expect(ingestCommandMock).toHaveBeenCalledTimes(1);
    expect(readCommandMock).not.toHaveBeenCalled();
  });
});
