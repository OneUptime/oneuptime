import {
  ClickhouseAppInstance,
  ClickhouseClient,
} from "../../../../Server/Infrastructure/ClickhouseDatabase";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import Redis from "../../../../Server/Infrastructure/Redis";
import { readDatastoreVersions } from "../../../../Server/Utils/InstanceHealth/DatastoreVersions";
import { InstallationHealthDatastoreVersions } from "../../../../Types/InstallationHealth/DatastoreVersionHealth";
import logger from "../../../../Server/Utils/Logger";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource } from "typeorm";
import "../../TestingUtils/Init";

/*
 * What PostgreSQL, ClickHouse and Valkey say they run, for OneUptime
 * Health's datastore version findings (#12893): one question to each that
 * answered, and null for one that did not answer, or did not say.
 */

const ALL: { postgres: boolean; clickhouse: boolean; valkey: boolean } = {
  postgres: true,
  clickhouse: true,
  valkey: true,
};

let asked: Array<string> = [];
// The abort signal each ClickHouse question was handed, if any.
let clickhouseSignals: Array<AbortSignal | undefined> = [];

const postgres: (version: unknown) => DataSource = (
  version: unknown,
): DataSource => {
  return {
    query: async (sql: string): Promise<Array<{ server_version: unknown }>> => {
      asked.push(sql);

      if (version instanceof Error) {
        throw version;
      }

      return [{ server_version: version }];
    },
  } as unknown as DataSource;
};

const clickhouse: (version: unknown) => ClickhouseClient = (
  version: unknown,
): ClickhouseClient => {
  return {
    query: async (options: {
      query: string;
      format: string;
      abort_signal?: AbortSignal;
    }) => {
      asked.push(`${options.query} (${options.format})`);
      clickhouseSignals.push(options.abort_signal);

      return {
        json: async (): Promise<unknown> => {
          return { data: [{ version: version }] };
        },
      };
    },
  } as unknown as ClickhouseClient;
};

const valkey: (info: string) => never = (info: string): never => {
  return {
    info: async (section: string): Promise<string> => {
      asked.push(`INFO ${section}`);
      return info;
    },
  } as never;
};

describe("readDatastoreVersions", () => {
  beforeEach(() => {
    asked = [];
    clickhouseSignals = [];
    jest.spyOn(logger, "debug").mockImplementation((): void => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("asks each datastore once, and keeps what it says, with the day it was read", async () => {
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue(postgres("15.10 (Debian 15.10-1.pgdg120+1)"));
    jest
      .spyOn(ClickhouseAppInstance, "getDataSource")
      .mockReturnValue(clickhouse("26.7.38.18"));
    jest
      .spyOn(Redis, "getClient")
      .mockReturnValue(
        valkey(
          "# Server\r\nredis_version:7.2.4\r\nserver_name:valkey\r\nvalkey_version:9.1.0\r\n",
        ),
      );
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);

    const versions: InstallationHealthDatastoreVersions =
      await readDatastoreVersions(ALL);

    expect(versions).toEqual({
      postgres: "15.10 (Debian 15.10-1.pgdg120+1)",
      clickhouse: "26.7.38.18",
      valkey: "9.1.0",
      readOn: expect.stringMatching(/^\d{4}-\d{2}-\d{2}$/),
    });
    expect(asked.sort()).toEqual(
      [
        "SHOW server_version",
        "SELECT version() AS version (JSON)",
        "INFO server",
      ].sort(),
    );
  });

  test("a Redis in Valkey's place says no Valkey version", async () => {
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue(null as never);
    jest
      .spyOn(ClickhouseAppInstance, "getDataSource")
      .mockReturnValue(null as unknown as ClickhouseClient);
    jest
      .spyOn(Redis, "getClient")
      .mockReturnValue(valkey("# Server\r\nredis_version:7.2.4\r\n"));
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);

    expect((await readDatastoreVersions(ALL)).valkey).toBeNull();
  });

  test("a datastore that did not answer is not asked", async () => {
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue(postgres("17.2"));
    jest
      .spyOn(ClickhouseAppInstance, "getDataSource")
      .mockReturnValue(clickhouse("26.7.38.18"));
    jest
      .spyOn(Redis, "getClient")
      .mockReturnValue(valkey("valkey_version:9.1.0\r\n"));
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);

    const versions: InstallationHealthDatastoreVersions =
      await readDatastoreVersions({
        postgres: true,
        clickhouse: false,
        valkey: false,
      });

    expect(versions.postgres).toBe("17.2");
    expect(versions.clickhouse).toBeNull();
    expect(versions.valkey).toBeNull();
    expect(asked).toEqual(["SHOW server_version"]);
  });

  test("a failed question, or an answer that is no version, is null, and the rest still come", async () => {
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue(postgres(new Error("connection terminated")));
    jest
      .spyOn(ClickhouseAppInstance, "getDataSource")
      .mockReturnValue(clickhouse(42));
    jest
      .spyOn(Redis, "getClient")
      .mockReturnValue(valkey(`valkey_version:${"9".repeat(500)}\r\n`));
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);

    const versions: InstallationHealthDatastoreVersions =
      await readDatastoreVersions(ALL);

    expect(versions.postgres).toBeNull();
    expect(versions.clickhouse).toBeNull();
    // Kept to a length worth keeping.
    expect(versions.valkey).toHaveLength(100);
  });

  test("OneUptime Health's read deadline ends ClickHouse's question with the read (#12760)", async () => {
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue(null as never);
    jest
      .spyOn(ClickhouseAppInstance, "getDataSource")
      .mockReturnValue(clickhouse("26.7.38.18"));
    jest.spyOn(Redis, "getClient").mockReturnValue(null);

    const controller: AbortController = new AbortController();

    await readDatastoreVersions(ALL, controller.signal);
    // Without one, the question is asked as before.
    await readDatastoreVersions(ALL);

    expect(clickhouseSignals).toEqual([controller.signal, undefined]);
  });
});
