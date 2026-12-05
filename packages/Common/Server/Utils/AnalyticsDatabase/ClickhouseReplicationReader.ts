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
import {
  escapeClickhouseStringLiteral,
  queryClickhouseAcrossReplicas,
  queryClickhouseRows,
} from "./ClickhouseSystemTables";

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

export interface ClickhouseReplicationReading {
  replicas: ClickhouseReplicasState | null;
  distributionQueue: ClickhouseDistributionQueueState | null;
  keeper: ClickhouseKeeperState | null;
}

// How many read-only tables the finding names.
export const MAX_READ_ONLY_TABLE_NAMES: number = 5;

function toCount(value: unknown): number {
  const parsed: number = Number(value);

  return Number.isFinite(parsed) && parsed > 0 ? Math.floor(parsed) : 0;
}

async function queryFirstRow(
  client: ClickhouseClient,
  query: string,
  abortSignal: AbortSignal | undefined,
): Promise<JSONObject> {
  return (
    (
      await queryClickhouseRows(client, query, { abortSignal: abortSignal })
    )[0] || {}
  );
}

// One row of a system table, across the replicas (ClickhouseSystemTables).
async function queryAcrossReplicas(
  client: ClickhouseClient,
  queryOf: (source: string) => string,
  systemTable: string,
  abortSignal: AbortSignal | undefined,
): Promise<JSONObject> {
  return (
    (
      await queryClickhouseAcrossReplicas({
        client: client,
        queryOf: queryOf,
        systemTable: systemTable,
        reader: "ClickhouseReplicationReader",
        abortSignal: abortSignal,
      })
    )[0] || {}
  );
}

/*
 * Each read takes the doctor's signal, which ends its query at the read's
 * deadline (#12760).
 */
export async function readClickhouseReplicas(
  client: ClickhouseClient,
  abortSignal?: AbortSignal | undefined,
): Promise<ClickhouseReplicasState> {
  const database: string = escapeClickhouseStringLiteral(ClickhouseDatabase);
  const row: JSONObject = await queryAcrossReplicas(
    client,
    (source: string): string => {
      return `SELECT uniqExact(database, table) AS tables, uniqExactIf((database, table), is_readonly) AS read_only, uniqExactIf((database, table), is_session_expired) AS session_expired, max(absolute_delay) AS max_delay, sumIf(total_replicas - active_replicas, total_replicas > active_replicas) AS missing_replicas, arraySort(groupUniqArrayIf(concat(database, '.', table), is_readonly)) AS read_only_tables FROM ${source} WHERE database = '${database}'`;
    },
    "system.replicas",
    abortSignal,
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
  abortSignal?: AbortSignal | undefined,
): Promise<ClickhouseDistributionQueueState> {
  const database: string = escapeClickhouseStringLiteral(ClickhouseDatabase);
  const row: JSONObject = await queryAcrossReplicas(
    client,
    (source: string): string => {
      return `SELECT sum(data_files) AS files, sumIf(data_files, error_count > 0) AS failing_files, max(error_count) AS max_errors, argMax(table, error_count) AS failing_table FROM ${source} WHERE database = '${database}'`;
    },
    "system.distribution_queue",
    abortSignal,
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
  abortSignal?: AbortSignal | undefined,
): Promise<ClickhouseKeeperState> {
  try {
    const row: JSONObject = await queryFirstRow(
      client,
      "SELECT count() AS sessions, countIf(is_expired) AS expired FROM system.zookeeper_connection",
      abortSignal,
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

/*
 * Told of each part that could not be read, by what it is and why, so the
 * doctor names its check as one that could not run (#12759) rather than
 * read the part as healthy.
 */
export type ClickhouseReplicationReadFailure = (
  what: string,
  err: unknown,
) => void;

async function readOrNull<T>(
  read: () => Promise<T>,
  what: string,
  onFailure: ClickhouseReplicationReadFailure | undefined,
): Promise<T | null> {
  try {
    return await read();
  } catch (err) {
    logger.debug(
      `ClickhouseReplicationReader: could not read ${what}: ${
        err instanceof Error ? err.message : String(err)
      }`,
    );
    onFailure?.(what, err);
    return null;
  }
}

export async function readClickhouseReplicationHealth(
  client: ClickhouseClient,
  options?: {
    onFailure?: ClickhouseReplicationReadFailure | undefined;
    // The doctor's, which ends each query at the read's deadline (#12760).
    abortSignal?: AbortSignal | undefined;
  },
): Promise<ClickhouseReplicationReading> {
  const [replicas, distributionQueue, keeper]: [
    ClickhouseReplicasState | null,
    ClickhouseDistributionQueueState | null,
    ClickhouseKeeperState | null,
  ] = await Promise.all([
    readOrNull(
      () => {
        return readClickhouseReplicas(client, options?.abortSignal);
      },
      "the replicated tables",
      options?.onFailure,
    ),
    readOrNull(
      () => {
        return readClickhouseDistributionQueue(client, options?.abortSignal);
      },
      "the distributed insert queue",
      options?.onFailure,
    ),
    readOrNull(
      () => {
        return readClickhouseKeeper(client, options?.abortSignal);
      },
      "the Keeper session",
      options?.onFailure,
    ),
  ]);

  return {
    replicas: replicas,
    distributionQueue: distributionQueue,
    keeper: keeper,
  };
}
