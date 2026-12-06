import { ClickhouseAppInstance } from "../../Infrastructure/ClickhouseDatabase";
import PostgresAppInstance from "../../Infrastructure/PostgresDatabase";
import Redis, { ClientType } from "../../Infrastructure/Redis";
import { parseRedisInfo } from "./RedisHealth";
import Dictionary from "../../../Types/Dictionary";
import { InstallationHealthDatastoreVersions } from "../../../Types/InstallationHealth/DatastoreVersionHealth";
import OneUptimeDate from "../../../Types/Date";
import logger from "../Logger";

/*
 * What PostgreSQL, ClickHouse and Valkey say they run, for OneUptime
 * Health's datastore version findings (#12893,
 * Types/InstallationHealth/DatastoreVersionHealth). One cheap question to
 * each that answers: SHOW server_version, SELECT version(), and INFO
 * server. One that does not answer is left out (null), as its own finding
 * says it does not answer; so is one that does not say, such as a Redis in
 * Valkey's place.
 */

// A version as a datastore wrote it, cut to a length worth keeping.
const MAX_VERSION_LENGTH: number = 100;

const asVersion: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string" || !value.trim()) {
    return null;
  }

  return value.trim().substring(0, MAX_VERSION_LENGTH);
};

async function readPostgresVersion(): Promise<string | null> {
  try {
    const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
      PostgresAppInstance.getDataSource();

    if (!dataSource) {
      return null;
    }

    const rows: Array<{ server_version?: unknown }> = await dataSource.query(
      "SHOW server_version",
    );

    return asVersion(rows?.[0]?.server_version);
  } catch (err) {
    logger.debug("DatastoreVersions: could not read PostgreSQL's version");
    logger.debug(err);
    return null;
  }
}

async function readClickhouseVersion(
  signal?: AbortSignal,
): Promise<string | null> {
  try {
    const client: ReturnType<typeof ClickhouseAppInstance.getDataSource> =
      ClickhouseAppInstance.getDataSource();

    if (!client) {
      return null;
    }

    const result: { data?: Array<{ version?: unknown }> } = (await (
      await client.query({
        query: "SELECT version() AS version",
        format: "JSON",
        // OneUptime Health's deadline ends the query with its read (#12760).
        ...(signal ? { abort_signal: signal } : {}),
      })
    ).json()) as { data?: Array<{ version?: unknown }> };

    return asVersion(result.data?.[0]?.version);
  } catch (err) {
    logger.debug("DatastoreVersions: could not read ClickHouse's version");
    logger.debug(err);
    return null;
  }
}

async function readValkeyVersion(): Promise<string | null> {
  try {
    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return null;
    }

    const info: Dictionary<string> = parseRedisInfo(
      await client.info("server"),
    );

    // A Redis in Valkey's place says no valkey_version: nothing is said of it.
    return asVersion(info["valkey_version"]);
  } catch (err) {
    logger.debug("DatastoreVersions: could not read Valkey's version");
    logger.debug(err);
    return null;
  }
}

// Which datastores answered OneUptime Health's ping: only those are asked.
export interface DatastoresAnswering {
  postgres: boolean;
  clickhouse: boolean;
  valkey: boolean;
}

export async function readDatastoreVersions(
  answering: DatastoresAnswering,
  signal?: AbortSignal,
): Promise<InstallationHealthDatastoreVersions> {
  const [postgres, clickhouse, valkey] = await Promise.all([
    answering.postgres ? readPostgresVersion() : Promise.resolve(null),
    answering.clickhouse
      ? readClickhouseVersion(signal)
      : Promise.resolve(null),
    answering.valkey ? readValkeyVersion() : Promise.resolve(null),
  ]);

  return {
    postgres: postgres,
    clickhouse: clickhouse,
    valkey: valkey,
    readOn: OneUptimeDate.getCurrentDate().toISOString().substring(0, 10),
  };
}
