import DataMigrationBase from "./DataMigrationBase";
import ClickHouseMigrationUtil from "./ClickHouseMigrationUtil";
import Metric from "Common/Models/AnalyticsModels/Metric";
import { MigrationExecuteOptions } from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import {
  getStorageTableName,
  onClusterClause,
} from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import logger from "Common/Server/Utils/Logger";
import AnalyticsTableColumn from "Common/Types/AnalyticsDatabase/TableColumn";
import { MONITOR_STEP_ID_COLUMN } from "Common/Types/Monitor/MonitorStepIdColumn";

// What a column's default reads like in system.columns.
export interface ColumnDefault {
  kind: string;
  expression: string;
}

// Spaces and parentheses aside, as ClickHouse reformats an expression it stores.
const EXPRESSION_NOISE: RegExp = /[\s()]+/g;

/**
 * Adds `monitorStepId` to the metric table (#11581): the step of the monitor
 * whose check wrote a row, which a window of one step filters by instead of
 * the attributes map when the step is all it takes from the map
 * (MetricService.readMonitorWindowRows: an over-time window).
 *
 *   MetricItemV3Local: monitorStepId String DEFAULT attributes['monitorStepId']
 *                      CODEC(ZSTD(1))
 *   MetricItemV3:      the same column on the Distributed wrapper
 *
 * SAFE ON A LARGE TABLE: the ALTER writes no part and queues no mutation.
 * ADD COLUMN is a change of metadata, and a part stored before it has no
 * file for the column, so ClickHouse reads the DEFAULT from that row's own
 * attributes as it reads the part: an old row filters exactly as a new one,
 * at what the map cost every read before the column. A part keeps reading it
 * that way until it merges - the merge writes the column out - and every
 * part stored after the column holds it from the start, since no writer
 * names it and ClickHouse fills it as it stores the row. An over-time window
 * looks back hours (a day at most, as the dashboard offers them), so windows
 * read the stored column as the day's parts merge, and the parts of earlier
 * days that no longer merge only until they fall out of every window - a
 * window reaching further reads them at what it always cost. No MATERIALIZE
 * COLUMN, on purpose: it would read the whole map of every part to spare the
 * windows reading it for a day.
 *
 * The DEFAULT has to arrive WITH the column: rows read the expression only if
 * the column was added with it. Boot schema-sync (createTables ->
 * reconcileColumns, then the Distributed wrapper's re-sync `AS` the local
 * table, which copies the DEFAULT) runs before data migrations and already
 * adds the column as the model declares it, so on a normal upgrade every step
 * below finds the work done. What this migration adds:
 *
 *  1. The local table: the column through the same generator boot uses
 *     (type, DEFAULT, codec) when it is missing, and the DEFAULT put back
 *     (MODIFY COLUMN ... DEFAULT, metadata-only) on a column that was added
 *     without it - its rows stored before it would otherwise read "" and
 *     drop out of every window of a step.
 *  2. The Distributed wrapper: the same. Reads go to the local tables, but an
 *     INSERT through the wrapper that leaves the column out - every insert -
 *     is filled from the WRAPPER's default before it reaches a shard, so
 *     without the expression there each new row would be stored with "".
 *
 * Until a table has the column, MetricService reads the step from the map
 * (MonitorStepColumnReads): the migrate Job does not hold the upgrade back,
 * and a host of a cluster can apply the ALTER after the others.
 *
 * Cluster-aware (`runsInClusterMode` left at true): the analytics schema is
 * always a cluster. Every statement is ON CLUSTER. Safe to run again, and
 * twice at once: each step is IF NOT EXISTS or a re-statement of the same
 * DEFAULT.
 */
export default class AddMonitorStepIdToMetricTable extends DataMigrationBase {
  public constructor() {
    super("AddMonitorStepIdToMetricTable");
  }

  // The model's monitorStepId column, which carries the DEFAULT.
  public static getColumn(model: Metric): AnalyticsTableColumn | undefined {
    return model.tableColumns.find((column: AnalyticsTableColumn): boolean => {
      return column.key === MONITOR_STEP_ID_COLUMN;
    });
  }

  /*
   * The Distributed wrapper's column: the type and DEFAULT of the local one.
   * No codec - the wrapper stores nothing.
   */
  public static getDistributedAddColumnStatement(
    model: Metric,
    column: AnalyticsTableColumn,
  ): string {
    return `ALTER TABLE ${model.tableName}${onClusterClause()} ADD COLUMN IF NOT EXISTS ${column.key} String${StatementGenerator.toDefaultExpressionClause(column)}`;
  }

  // Metadata-only: the type, codec and the values already written stay.
  public static getSetDefaultStatement(
    table: string,
    column: AnalyticsTableColumn,
  ): string {
    return `ALTER TABLE ${table}${onClusterClause()} MODIFY COLUMN ${column.key}${StatementGenerator.toDefaultExpressionClause(column)}`;
  }

  public static hasModelDefault(
    found: ColumnDefault,
    column: AnalyticsTableColumn,
  ): boolean {
    return (
      found.kind === "DEFAULT" &&
      found.expression.replace(EXPRESSION_NOISE, "") ===
        (column.defaultExpression || "").replace(EXPRESSION_NOISE, "")
    );
  }

  public override async migrate(): Promise<void> {
    const model: Metric = new Metric();
    const column: AnalyticsTableColumn | undefined =
      AddMonitorStepIdToMetricTable.getColumn(model);

    if (!column || !column.defaultExpression) {
      /*
       * The model declares it (a test holds it to that); if it ever stops,
       * there is nothing to add, and halting every later migration over it
       * would be the wrong trade.
       */
      logger.warn(
        `AddMonitorStepIdToMetricTable: ${model.tableName} does not declare ${MONITOR_STEP_ID_COLUMN} with its DEFAULT; skipping.`,
      );
      return;
    }

    const failures: Array<string> = [];

    // The local table first: the wrapper never names a column its shards lack.
    for (const table of [
      getStorageTableName(model.tableName),
      model.tableName,
    ]) {
      const isStorageTable: boolean = table !== model.tableName;

      try {
        /*
         * Boot and the migrate Job create the analytics tables before data
         * migrations run, from a model that already declares the column, so
         * a table that does not exist has nothing to add.
         */
        if (!(await ClickHouseMigrationUtil.tableExists(table))) {
          logger.info(
            `AddMonitorStepIdToMetricTable: ${table} does not exist; nothing to add.`,
          );
          continue;
        }

        const found: ColumnDefault | null =
          await ClickHouseMigrationUtil.getColumnDefault(table, column.key);

        if (!found) {
          if (isStorageTable) {
            // ADD COLUMN IF NOT EXISTS ... DEFAULT ... CODEC, ON CLUSTER.
            await MetricService.addColumnInDatabase(column);
          } else {
            await MetricService.execute(
              AddMonitorStepIdToMetricTable.getDistributedAddColumnStatement(
                model,
                column,
              ),
              MigrationExecuteOptions,
            );
          }

          logger.info(
            `AddMonitorStepIdToMetricTable: added ${table}.${column.key} with its DEFAULT.`,
          );
          continue;
        }

        if (AddMonitorStepIdToMetricTable.hasModelDefault(found, column)) {
          logger.info(
            `AddMonitorStepIdToMetricTable: ${table}.${column.key} is already there with its DEFAULT.`,
          );
          continue;
        }

        await MetricService.execute(
          AddMonitorStepIdToMetricTable.getSetDefaultStatement(table, column),
          MigrationExecuteOptions,
        );

        logger.info(
          `AddMonitorStepIdToMetricTable: ${table}.${column.key} had no DEFAULT (${found.kind || "none"}); set it, so the rows stored before it read their step.`,
        );
      } catch (err) {
        logger.error(`AddMonitorStepIdToMetricTable: failed on ${table}:`);
        logger.error(err as Error);

        failures.push(
          `${table}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }

    /*
     * Both tables are tried before failing, and then the migration does
     * fail rather than be recorded as done with a table whose rows would
     * read "": the runner stops the chain here and the next run tries again;
     * a step already done is not done twice. Monitors read the step from the
     * map meanwhile.
     */
    if (failures.length > 0) {
      throw new Error(
        `AddMonitorStepIdToMetricTable: could not add ${column.key} on ${failures.join("; ")}`,
      );
    }
  }

  public override async rollback(): Promise<void> {
    /*
     * Deliberately a no-op. Dropping the column would refuse every read that
     * names it, to undo a metadata-only add, and a re-run of migrate() is
     * safe anyway.
     */
    return;
  }
}
