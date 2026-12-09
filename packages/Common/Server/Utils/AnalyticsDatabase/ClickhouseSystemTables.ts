import { ClickhouseClient } from "../../Infrastructure/ClickhouseDatabase";
import { JSONObject } from "../../../Types/JSON";
import logger from "../Logger";
import { getClickhouseClusterName } from "./ClusterConfig";

/*
 * HOW THE DOCTOR READS CLICKHOUSE'S SYSTEM TABLES: replication (#12765) and
 * the telemetry kept past its retention (#12779). Each query is held to ten
 * seconds, and a table that every node keeps of its own (system.parts,
 * system.replicas) is read on every replica of the cluster, or on this node
 * alone when the cluster cannot be asked.
 */

type ClickhouseJsonResult = { data?: Array<JSONObject> };

export const CLICKHOUSE_SYSTEM_QUERY_SETTINGS: {
  max_execution_time: number;
} = {
  max_execution_time: 10,
};

// A value put between single quotes in a query, as ClickHouse reads it there.
export function escapeClickhouseStringLiteral(value: string): string {
  return value.replace(/\\/g, "\\\\").replace(/'/g, "\\'");
}

export async function queryClickhouseRows(
  client: ClickhouseClient,
  query: string,
  options?: { abortSignal?: AbortSignal | undefined },
): Promise<Array<JSONObject>> {
  const result: ClickhouseJsonResult = (await (
    await client.query({
      query: query,
      format: "JSON",
      clickhouse_settings: CLICKHOUSE_SYSTEM_QUERY_SETTINGS,
      // The doctor's deadline ends the query with its read (#12760).
      ...(options?.abortSignal ? { abort_signal: options.abortSignal } : {}),
    })
  ).json()) as ClickhouseJsonResult;

  return Array.isArray(result.data) ? result.data : [];
}

export interface ClickhouseSystemTableRows {
  rows: Array<JSONObject>;
  // False when the cluster could not be asked, and the rows are this node's alone.
  everyReplica: boolean;
}

/*
 * A system table on every replica, or on this node alone when the cluster
 * cannot be asked (a cluster of one named otherwise, a replica down), saying
 * which. `queryOf` writes the query over the source it is given.
 */
export async function readClickhouseSystemTable(data: {
  client: ClickhouseClient;
  queryOf: (source: string) => string;
  systemTable: string;
  // Who asks, for the log line.
  reader: string;
  // The doctor's deadline (#12760): once it passes, this node is not asked instead.
  abortSignal?: AbortSignal | undefined;
}): Promise<ClickhouseSystemTableRows> {
  const cluster: string = escapeClickhouseStringLiteral(
    getClickhouseClusterName(),
  );

  try {
    return {
      rows: await queryClickhouseRows(
        data.client,
        data.queryOf(`clusterAllReplicas('${cluster}', ${data.systemTable})`),
        { abortSignal: data.abortSignal },
      ),
      everyReplica: true,
    };
  } catch (err) {
    if (data.abortSignal?.aborted) {
      throw err;
    }

    logger.debug(
      `${data.reader}: could not read ${data.systemTable} on every replica, reading this node's: ${
        err instanceof Error ? err.message : String(err)
      }`,
    );

    return {
      rows: await queryClickhouseRows(
        data.client,
        data.queryOf(data.systemTable),
        { abortSignal: data.abortSignal },
      ),
      everyReplica: false,
    };
  }
}

// The rows alone, for a reader that can make do with this node's.
export async function queryClickhouseAcrossReplicas(data: {
  client: ClickhouseClient;
  queryOf: (source: string) => string;
  systemTable: string;
  reader: string;
  abortSignal?: AbortSignal | undefined;
}): Promise<Array<JSONObject>> {
  return (await readClickhouseSystemTable(data)).rows;
}
