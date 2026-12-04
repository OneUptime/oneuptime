import { ClickhouseDatabase } from "../../EnvironmentConfig";
import { ClickhouseClient } from "../../Infrastructure/ClickhouseDatabase";
import {
  CLICKHOUSE_KEEPER_ERROR_CODES,
  ClickhouseDistributionQueueState,
  ClickhouseInsertRefusalCode,
  ClickhouseKeeperState,
  ClickhouseReplicasState,
  getClickhouseInsertRefusalCode,
  readClickhouseTableName,
} from "../../../Types/AnalyticsDatabase/ClickhouseReplicationHealth";
import { JSONObject } from "../../../Types/JSON";
import logger from "../Logger";
import { getClickhouseClusterName } from "./ClusterConfig";

/*
 * WHAT THE DOCTOR READS OF CLICKHOUSE'S REPLICATION (#12765): read-only
 * tables, the Distributed tables' insert queue and the Keeper session
 * (Types/AnalyticsDatabase/ClickhouseReplicationHealth says why).
 *
 * Three small aggregates of ClickHouse's system tables, each with
 * max_execution_time = 10, run side by side. Each that fails is null -
 * unknown, never healthy - and fails no other. The replicas and the queue
 * are read on every replica of the cluster (clusterAllReplicas), a table
 * read-only on one node refusing the inserts sent there, and on this node
 * alone when the cluster cannot be asked. The Keeper session is this
 * node's.
 */

type ClickhouseJsonResult = { data?: Array<JSONObject> };

export interface ClickhouseReplicationReading {
  replicas: ClickhouseReplicasState | null;
  distributionQueue: ClickhouseDistributionQueueState | null;
  keeper: ClickhouseKeeperState | null;
}

// How many read-only tables the finding names.
export const MAX_READ_ONLY_TABLE_NAMES: number = 5;

const QUERY_SETTINGS: { max_execution_time: number } = {
  max_execution_time: 10,
};

function toCount(value: unknown): number {
  const parsed: number = Number(value);

  return Number.isFinite(parsed) && parsed > 0 ? Math.floor(parsed) : 0;
}

function escapeStringLiteral(value: string): string {
  return value.replace(/\\/g, "\\\\").replace(/'/g, "\\'");
}

async function queryFirstRow(
  client: ClickhouseClient,
  query: string,
): Promise<JSONObject> {
  const result: ClickhouseJsonResult = (await (
    await client.query({
      query: query,
      format: "JSON",
      clickhouse_settings: QUERY_SETTINGS,
    })
  ).json()) as ClickhouseJsonResult;

  return result.data?.[0] || {};
}

/*
 * A system table on every replica, or on this node alone when the cluster
 * cannot be asked (a cluster of one named otherwise, a replica down).
 */
async function queryAcrossReplicas(
  client: ClickhouseClient,
  queryOf: (source: string) => string,
  systemTable: string,
): Promise<JSONObject> {
  const cluster: string = escapeStringLiteral(getClickhouseClusterName());

  try {
    return await queryFirstRow(
      client,
      queryOf(`clusterAllReplicas('${cluster}', ${systemTable})`),
    );
  } catch (err) {
    logger.debug(
      `ClickhouseReplicationReader: could not read ${systemTable} on every replica, reading this node's: ${
        err instanceof Error ? err.message : String(err)
      }`,
    );

    return await queryFirstRow(client, queryOf(systemTable));
  }
}

export async function readClickhouseReplicas(
  client: ClickhouseClient,
): Promise<ClickhouseReplicasState> {
  const database: string = escapeStringLiteral(ClickhouseDatabase);
  const row: JSONObject = await queryAcrossReplicas(
    client,
    (source: string): string => {
      return `SELECT uniqExact(database, table) AS tables, uniqExactIf((database, table), is_readonly) AS read_only, uniqExactIf((database, table), is_session_expired) AS session_expired, max(absolute_delay) AS max_delay, sumIf(total_replicas - active_replicas, total_replicas > active_replicas) AS missing_replicas, arraySort(groupUniqArrayIf(concat(database, '.', table), is_readonly)) AS read_only_tables FROM ${source} WHERE database = '${database}'`;
    },
    "system.replicas",
  );

  const names: Array<string> = Array.isArray(row["read_only_tables"])
    ? (row["read_only_tables"] as Array<unknown>)
        .map(readClickhouseTableName)
        .filter((name: string | null): name is string => {
          return name !== null;
        })
    : [];

  return {
    tables: toCount(row["tables"]),
    readOnlyTables: toCount(row["read_only"]),
    sessionExpiredTables: toCount(row["session_expired"]),
    maxDelaySeconds: toCount(row["max_delay"]),
    missingReplicas: toCount(row["missing_replicas"]),
    readOnlyTableNames: names.slice(0, MAX_READ_ONLY_TABLE_NAMES),
  };
}

export async function readClickhouseDistributionQueue(
  client: ClickhouseClient,
): Promise<ClickhouseDistributionQueueState> {
  const database: string = escapeStringLiteral(ClickhouseDatabase);
  const row: JSONObject = await queryAcrossReplicas(
    client,
    (source: string): string => {
      return `SELECT sum(data_files) AS files, sumIf(data_files, error_count > 0) AS failing_files, max(error_count) AS max_errors, argMax(table, error_count) AS failing_table FROM ${source} WHERE database = '${database}'`;
    },
    "system.distribution_queue",
  );

  const maxErrorCount: number = toCount(row["max_errors"]);

  return {
    files: toCount(row["files"]),
    failingFiles: toCount(row["failing_files"]),
    maxErrorCount: maxErrorCount,
    failingTable:
      maxErrorCount > 0 ? readClickhouseTableName(row["failing_table"]) : null,
  };
}

/*
 * This node's Keeper sessions. ClickHouse answers the question with a
 * Keeper error when it cannot open one: that is the answer too.
 */
export async function readClickhouseKeeper(
  client: ClickhouseClient,
): Promise<ClickhouseKeeperState> {
  try {
    const row: JSONObject = await queryFirstRow(
      client,
      "SELECT count() AS sessions, countIf(is_expired) AS expired FROM system.zookeeper_connection",
    );

    return {
      sessions: toCount(row["sessions"]),
      expiredSessions: toCount(row["expired"]),
      errorCode: null,
    };
  } catch (err) {
    const code: ClickhouseInsertRefusalCode | null =
      getClickhouseInsertRefusalCode(err);

    if (code && CLICKHOUSE_KEEPER_ERROR_CODES.includes(code)) {
      return { sessions: 0, expiredSessions: 0, errorCode: code };
    }

    throw err;
  }
}

async function readOrNull<T>(
  read: () => Promise<T>,
  what: string,
): Promise<T | null> {
  try {
    return await read();
  } catch (err) {
    logger.debug(
      `ClickhouseReplicationReader: could not read ${what}: ${
        err instanceof Error ? err.message : String(err)
      }`,
    );
    return null;
  }
}

export async function readClickhouseReplicationHealth(
  client: ClickhouseClient,
): Promise<ClickhouseReplicationReading> {
  const [replicas, distributionQueue, keeper]: [
    ClickhouseReplicasState | null,
    ClickhouseDistributionQueueState | null,
    ClickhouseKeeperState | null,
  ] = await Promise.all([
    readOrNull(() => {
      return readClickhouseReplicas(client);
    }, "system.replicas"),
    readOrNull(() => {
      return readClickhouseDistributionQueue(client);
    }, "system.distribution_queue"),
    readOrNull(() => {
      return readClickhouseKeeper(client);
    }, "system.zookeeper_connection"),
  ]);

  return {
    replicas: replicas,
    distributionQueue: distributionQueue,
    keeper: keeper,
  };
}
