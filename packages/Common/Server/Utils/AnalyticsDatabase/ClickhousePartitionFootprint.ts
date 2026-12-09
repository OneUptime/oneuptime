import { ClickhouseDatabase } from "../../EnvironmentConfig";
import { ClickhouseClient } from "../../Infrastructure/ClickhouseDatabase";
import { readClickhouseTableName } from "../../../Types/AnalyticsDatabase/ClickhouseReplicationHealth";
import {
  ClickhousePartitionFootprint,
  ClickhouseRetentionBacklog,
  getClickhouseRetentionBacklog,
  readClickhousePartitionId,
} from "../../../Types/AnalyticsDatabase/ClickhouseRetention";
import { JSONObject } from "../../../Types/JSON";
import logger from "../Logger";
import {
  ClickhouseSystemTableRows,
  escapeClickhouseStringLiteral,
  readClickhouseSystemTable,
} from "./ClickhouseSystemTables";
import { getClickhouseClusterName } from "./ClusterConfig";

/*
 * WHAT EACH PARTITION OF ONEUPTIME'S CLICKHOUSE TABLES TAKES, AND WHEN ITS
 * ROWS EXPIRE: one row a partition of a table on a disk of a node, from
 * system.parts alone - part metadata ClickHouse keeps in memory, so ten
 * thousand parts read in well under a second - on every replica, or on
 * this node when the cluster cannot be asked.
 *
 * What the doctor says of the telemetry kept past its retention (#12779,
 * Types/AnalyticsDatabase/ClickhouseRetention) is read from it, and so can
 * be how fast each disk fills: a daily partition's bytes are a day's.
 *
 * ClickHouse writes a part's expiry as 1970-01-01 when it carries none,
 * read here as no expiry. 64-bit counts come as strings in JSON.
 */

export interface ClickhousePartitionFootprintRead {
  partitions: Array<ClickhousePartitionFootprint>;
  // False when the cluster could not be asked, and the partitions are this node's alone.
  everyReplica: boolean;
}

function toPositive(value: unknown): number {
  const parsed: number = Number(value);

  return Number.isFinite(parsed) && parsed > 0 ? parsed : 0;
}

// Seconds since 1970 as an ISO time; null for none.
function toTime(value: unknown): string | null {
  const seconds: number = Number(value);

  return Number.isFinite(seconds) && seconds > 0
    ? new Date(seconds * 1000).toISOString()
    : null;
}

export function parseClickhousePartitionFootprint(
  row: JSONObject,
): ClickhousePartitionFootprint | null {
  const table: string | null = readClickhouseTableName(row["table"]);
  const partitionId: string | null = readClickhousePartitionId(
    row["partition_id"],
  );

  if (!table || !partitionId) {
    return null;
  }

  return {
    host: String(row["host"] || ""),
    disk: String(row["disk"] || ""),
    table: table,
    partitionId: partitionId,
    parts: toPositive(row["parts"]),
    bytes: toPositive(row["bytes"]),
    bytesWithoutTtl: toPositive(row["bytes_without_ttl"]),
    ttlMax: toTime(row["ttl_max"]),
  };
}

export async function readClickhousePartitionFootprint(
  client: ClickhouseClient,
  // The doctor's, which ends the query at the read's deadline (#12760).
  options?: { abortSignal?: AbortSignal | undefined },
): Promise<ClickhousePartitionFootprintRead> {
  const database: string = escapeClickhouseStringLiteral(ClickhouseDatabase);
  const read: ClickhouseSystemTableRows = await readClickhouseSystemTable({
    client: client,
    queryOf: (source: string): string => {
      return `SELECT hostName() AS host, disk_name AS disk, table, partition_id, count() AS parts, sum(bytes_on_disk) AS bytes, sumIf(bytes_on_disk, toUnixTimestamp(delete_ttl_info_max) = 0) AS bytes_without_ttl, max(toUnixTimestamp(delete_ttl_info_max)) AS ttl_max FROM ${source} WHERE active AND database = '${database}' GROUP BY host, disk, table, partition_id`;
    },
    systemTable: "system.parts",
    reader: "ClickhousePartitionFootprint",
    abortSignal: options?.abortSignal,
  });

  return {
    partitions: read.rows
      .map(parseClickhousePartitionFootprint)
      .filter(
        (
          partition: ClickhousePartitionFootprint | null,
        ): partition is ClickhousePartitionFootprint => {
          return partition !== null;
        },
      ),
    everyReplica: read.everyReplica,
  };
}

/*
 * The telemetry kept past its retention, as of now. Null when the cluster
 * could not be asked: a day past its retention on this node can still hold
 * rows within theirs on another shard, and the fix drops it on all of them.
 */
export async function readClickhouseRetentionBacklog(
  client: ClickhouseClient,
  now: Date = new Date(),
  options?: { abortSignal?: AbortSignal | undefined },
): Promise<ClickhouseRetentionBacklog | null> {
  const read: ClickhousePartitionFootprintRead =
    await readClickhousePartitionFootprint(client, options);

  if (!read.everyReplica) {
    logger.debug(
      "ClickhousePartitionFootprint: not judging the telemetry past its retention from this node's parts alone",
    );

    return null;
  }

  return getClickhouseRetentionBacklog({
    partitions: read.partitions,
    now: now,
    database: ClickhouseDatabase,
    cluster: getClickhouseClusterName(),
  });
}
