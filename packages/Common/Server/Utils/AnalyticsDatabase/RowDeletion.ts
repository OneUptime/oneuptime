import type { ClickhouseExecuteOptions } from "../../Services/AnalyticsDatabaseService";
import logger from "../Logger";
import { getStorageTableName, onClusterClause } from "./ClusterConfig";
import { SQL, Statement } from "./Statement";

/*
 * A DELETE OF ANALYTICS ROWS MARKS THEM, RATHER THAN REWRITING THE PARTS
 * THEY ARE IN (#12235).
 *
 * A delete through AnalyticsDatabaseService.deleteBy - a log line, span or
 * metric deleted through the API, the rollups of deleted metrics - was an
 * ALTER TABLE ... DELETE mutation on the local storage table, ON CLUSTER.
 * It rewrites every column of every part that holds one of the rows, and
 * the part's projections: a whole part of LogItemV3, gigabytes on a busy
 * install, to delete one log line.
 *
 * A lightweight DELETE - DELETE FROM <local table> ON CLUSTER ... WHERE -
 * writes only the _row_exists mask of the parts that hold the rows. Every
 * read leaves a masked row out, and the part's next merge drops it.
 * ClickHouse 24.8 and 26.7 both queue it ON CLUSTER as one replicated
 * mutation of the table, as they queue the ALTER; neither takes a DELETE
 * on a Distributed table.
 *
 *   - It is sent without waiting for the rows to go
 *     (lightweight_deletes_sync = 0), as the mutation was (mutations_sync
 *     left at 0): it returns once every node holds it.
 *   - ClickHouse refuses it on a table with projections unless the table's
 *     lightweight_mutation_projection_mode says to rebuild or drop them:
 *     26.7 throws by default, and 24.8 has no such setting. The data
 *     migration LetLightweightDeletesRebuildProjections sets 'rebuild' on
 *     those tables, where the server has the setting.
 *   - A refused DELETE is answered at once, before anything is queued. The
 *     rows are then deleted by the mutation, as before, and the table is
 *     sent the mutation for REFUSAL_REMEMBERED_MS rather than be refused
 *     again.
 *   - Any other failure of the DELETE is logged, and the mutation is sent
 *     too: the rows must go. A failure of the mutation is thrown, as it
 *     always was.
 *
 * Erasures do not use it, on purpose. An erasure takes the person's rows
 * off the disk; a lightweight DELETE leaves them in their part until a
 * merge rewrites it - for a part already merged to its full size, not
 * before retention drops it - and a read with apply_deleted_mask = 0 still
 * finds them. For rows that must leave storage in a predictable time,
 * ClickHouse's own guidance is the ALTER ... DELETE, which the session
 * replay, product analytics and security user erasures keep.
 */

// What a lightweight DELETE is sent with: queued, not waited for, as the mutation was.
export const LIGHTWEIGHT_DELETE_SETTINGS: Record<string, string> = {
  lightweight_deletes_sync: "0",
};

// How a delete went: rows marked (lightweight) or their parts rewritten (mutation).
export type RowDeletionKind = "lightweight" | "mutation";

// The two statements that delete the same rows from one table, on every node.
export interface RowDeletionStatements {
  // The table, as <database>.<local table>: what the log names and a refusal is remembered by.
  table: string;
  // DELETE FROM <local table> ON CLUSTER ... WHERE ...: marks the rows.
  lightweight: Statement;
  // ALTER TABLE <local table> ON CLUSTER ... DELETE WHERE ...: rewrites their parts.
  mutation: Statement;
}

// What runs a statement: an analytics service.
export interface RowDeletionExecutor {
  execute(
    statement: Statement,
    options?: ClickhouseExecuteOptions | undefined,
  ): Promise<unknown>;
}

// What ClickHouse answers a DELETE it will not run, by error name.
const REFUSAL_TYPES: ReadonlySet<string> = new Set<string>([
  // 24.8: a table with projections.
  "NOT_IMPLEMENTED",
  // 26.7: a table with projections and no lightweight_mutation_projection_mode; or lightweight deletes switched off.
  "SUPPORT_IS_DISABLED",
  // A server that does not know lightweight_deletes_sync.
  "UNKNOWN_SETTING",
]);

const REFUSAL_MESSAGE: RegExp =
  /DELETE query is not (?:allowed|supported)|\((?:NOT_IMPLEMENTED|SUPPORT_IS_DISABLED|UNKNOWN_SETTING)\)/;

export default class RowDeletion {
  // How long a table that refused a lightweight DELETE is sent the mutation instead.
  public static REFUSAL_REMEMBERED_MS: number = 60 * 60 * 1000;

  // Until when (epoch ms) each table, as <database>.<local table>, is sent the mutation.
  public static refusedUntil: Map<string, number> = new Map<string, number>();

  /*
   * The statements that delete the rows `where` matches from a table: from
   * its local storage table, ON CLUSTER, so every node of every shard does.
   */
  public static toStatements(data: {
    databaseName: string;
    tableName: string;
    where: Statement;
  }): RowDeletionStatements {
    const localTableName: string = getStorageTableName(data.tableName);

    return {
      table: `${data.databaseName}.${localTableName}`,
      lightweight: SQL`DELETE FROM ${data.databaseName}.${localTableName}`
        .append(onClusterClause())
        .append(" WHERE ")
        .append(data.where),
      mutation: SQL`ALTER TABLE ${data.databaseName}.${localTableName}`
        .append(onClusterClause())
        .append(" DELETE WHERE ")
        .append(data.where),
    };
  }

  /*
   * Deletes the rows: with the lightweight DELETE where ClickHouse takes it,
   * otherwise with the mutation. Answers which it was. The options are the
   * caller's for both; the DELETE's settings add LIGHTWEIGHT_DELETE_SETTINGS.
   */
  public static async run(data: {
    executor: RowDeletionExecutor;
    statements: RowDeletionStatements;
    options?: ClickhouseExecuteOptions | undefined;
  }): Promise<RowDeletionKind> {
    const table: string = data.statements.table;

    if ((this.refusedUntil.get(table) ?? 0) <= Date.now()) {
      try {
        await data.executor.execute(data.statements.lightweight, {
          ...(data.options || {}),
          clickhouseSettings: {
            ...(data.options?.clickhouseSettings || {}),
            ...LIGHTWEIGHT_DELETE_SETTINGS,
          },
        });

        this.refusedUntil.delete(table);

        return "lightweight";
      } catch (err) {
        if (this.isRefusal(err)) {
          this.refusedUntil.set(table, Date.now() + this.REFUSAL_REMEMBERED_MS);

          logger.debug(
            `${table} does not take a lightweight DELETE, so its rows are deleted by the mutation for the next ${Math.round(this.REFUSAL_REMEMBERED_MS / 60_000)}\u00A0minutes: ${err}`,
          );
        } else {
          logger.warn(
            `The lightweight DELETE on ${table} failed, so its rows are deleted by the mutation: ${err}`,
          );
        }
      }
    }

    await data.executor.execute(data.statements.mutation, data.options);

    return "mutation";
  }

  /*
   * Whether ClickHouse refused the DELETE outright, before queuing it: a
   * table with projections it will not touch, lightweight deletes switched
   * off, or a setting the server does not know. @clickhouse/client names
   * the error in `type`; a message from elsewhere still carries the name.
   */
  public static isRefusal(err: unknown): boolean {
    const type: unknown =
      err && typeof err === "object"
        ? (err as { type?: unknown }).type
        : undefined;

    if (typeof type === "string" && REFUSAL_TYPES.has(type)) {
      return true;
    }

    const message: string = err instanceof Error ? err.message : String(err);

    return REFUSAL_MESSAGE.test(message);
  }
}
