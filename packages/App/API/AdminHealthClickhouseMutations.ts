import {
  CH_DIAG_QUERY_SETTINGS,
  ClickhouseJsonResult,
  scrubSecretsFromMessage,
  toIsoOrNull,
  toNumberOrNull,
} from "./AdminHealthProbes";
import { ClickhouseAppInstance } from "Common/Server/Infrastructure/ClickhouseDatabase";
import logger from "Common/Server/Utils/Logger";
import {
  CLICKHOUSE_INSERT_SETTINGS,
  CLICKHOUSE_MUTATIONS_LISTED,
  ClickhouseMutation,
  ClickhouseMutationsAnswer,
  ClickhouseSetting,
  UNCHECKED_CLICKHOUSE_MUTATIONS,
} from "Common/Types/InstallationHealth/ClickhouseMutations";
import { JSONObject } from "Common/Types/JSON";

/*
 * What the ClickHouse page of OneUptime Health shows of mutations and merges,
 * on every edition (#12791, Common/Types/InstallationHealth/
 * ClickhouseMutations): the unfinished and failed mutations, why each
 * failed, the merges running and the settings that bound inserts. The same
 * system tables the support bundle reads (getClickhouseDiagnostics), without
 * its cluster probes: never a mutation's command, which can hold the values
 * of rows, and each failure reason with secrets masked.
 */

// As long as the support bundle keeps of a failure reason.
const FAIL_REASON_LENGTH: number = 500;

const query: (sql: string) => Promise<Array<JSONObject>> = async (
  sql: string,
): Promise<Array<JSONObject>> => {
  const client: ReturnType<typeof ClickhouseAppInstance.getDataSource> =
    ClickhouseAppInstance.getDataSource();

  if (!client) {
    throw new Error("ClickHouse is not connected");
  }

  const result: ClickhouseJsonResult = (await (
    await client.query({
      query: sql + CH_DIAG_QUERY_SETTINGS,
      format: "JSON",
    })
  ).json()) as ClickhouseJsonResult;

  return result.data || [];
};

const readSettings: () => Promise<Array<ClickhouseSetting>> = async (): Promise<
  Array<ClickhouseSetting>
> => {
  const names: string = CLICKHOUSE_INSERT_SETTINGS.map(
    (name: string): string => {
      return `'${name}'`;
    },
  ).join(",");

  try {
    // system.server_settings is not there on an older ClickHouse.
    const rows: Array<JSONObject> = await query(
      `SELECT name, value FROM system.server_settings WHERE name IN (${names}) ORDER BY name ASC`,
    );

    return rows.map((row: JSONObject): ClickhouseSetting => {
      return { name: String(row["name"]), value: String(row["value"]) };
    });
  } catch {
    logger.debug(
      "AdminHealth: system.server_settings unavailable on this ClickHouse version",
    );
    return [];
  }
};

export async function getClickhouseMutations(): Promise<ClickhouseMutationsAnswer> {
  if (!ClickhouseAppInstance.getDataSource()) {
    return UNCHECKED_CLICKHOUSE_MUTATIONS;
  }

  try {
    const summary: JSONObject =
      (
        await query(
          "SELECT countIf(is_done = 0) AS unfinished, countIf(latest_fail_reason != '') AS failed FROM system.mutations",
        )
      )[0] || {};

    // No `command` column: it can hold the values of rows.
    const rows: Array<JSONObject> = await query(
      `SELECT database, table, mutation_id, parts_to_do, create_time, latest_fail_time, latest_fail_reason FROM system.mutations WHERE is_done = 0 OR latest_fail_reason != '' ORDER BY create_time ASC LIMIT ${CLICKHOUSE_MUTATIONS_LISTED}`,
    );

    const merges: JSONObject =
      (await query("SELECT count() AS merges FROM system.merges"))[0] || {};

    return {
      checked: true,
      unfinished: toNumberOrNull(summary["unfinished"]),
      failed: toNumberOrNull(summary["failed"]),
      mutations: rows.map((row: JSONObject): ClickhouseMutation => {
        const reason: string = row["latest_fail_reason"]
          ? String(row["latest_fail_reason"])
          : "";

        return {
          database: String(row["database"]),
          table: String(row["table"]),
          mutationId: String(row["mutation_id"]),
          partsToDo: toNumberOrNull(row["parts_to_do"]),
          createdAt: toIsoOrNull(row["create_time"]),
          failedAt: reason ? toIsoOrNull(row["latest_fail_time"]) : null,
          failReason: reason
            ? scrubSecretsFromMessage(reason).substring(0, FAIL_REASON_LENGTH)
            : null,
        };
      }),
      activeMerges: toNumberOrNull(merges["merges"]),
      settings: await readSettings(),
    };
  } catch (err) {
    logger.error("AdminHealth: failed to read ClickHouse mutations");
    logger.error(err);

    return UNCHECKED_CLICKHOUSE_MUTATIONS;
  }
}
