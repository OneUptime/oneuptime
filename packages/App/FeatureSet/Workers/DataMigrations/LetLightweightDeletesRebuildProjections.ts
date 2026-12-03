import DataMigrationBase from "./DataMigrationBase";
import ClickHouseMigrationUtil, {
  ClickHouseJsonResult,
} from "./ClickHouseMigrationUtil";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import AnalyticsModels from "Common/Models/AnalyticsModels/Index";
import { MigrationExecuteOptions } from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";
import {
  getStorageTableName,
  onClusterClause,
} from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import logger from "Common/Server/Utils/Logger";

type ModelType = { new (): AnalyticsBaseModel };

// What a lightweight DELETE does to a table's projections, once this has run.
export const LIGHTWEIGHT_DELETE_PROJECTION_MODE: string = "rebuild";

// The tables ClickHouse refuses a lightweight DELETE on, unless they say what it does to their projections.
export function getProjectedModels(): Array<ModelType> {
  return AnalyticsModels.filter((modelType: ModelType): boolean => {
    return new modelType().projections.length > 0;
  });
}

/**
 * Lets a lightweight DELETE delete rows from the tables with projections
 * (#12235): sets their lightweight_mutation_projection_mode to 'rebuild'.
 *
 * AnalyticsDatabaseService.deleteBy deletes rows with a lightweight DELETE
 * now, which marks them deleted rather than rewriting every part that
 * holds one (Common/Server/Utils/AnalyticsDatabase/RowDeletion).
 * ClickHouse refuses one on a table with projections - the log, span,
 * security event and product analytics event tables - unless the table
 * says what to do with them: by default it throws, and those tables' rows
 * are deleted by the rewriting mutation instead. 'rebuild' rebuilds the
 * projections of each part the DELETE changes, from the rows the part
 * keeps, so a read of a projection leaves the deleted rows out as a read
 * of the table does. It reads the few columns a projection holds, where
 * the mutation rewrites every column.
 *
 * Per table, on its local storage table, ON CLUSTER: ALTER TABLE ...
 * MODIFY SETTING changes the table's metadata and rewrites nothing, and
 * each replica changes only its own copy, so it goes to every one. A table
 * that does not exist is left alone: boot and the migrate Job create the
 * analytics tables before data migrations run.
 *
 * ClickHouse 24.8 has no such setting, and refuses a lightweight DELETE on
 * every table with projections: on a server without the setting this
 * changes nothing, and those tables' rows are deleted by the mutation, as
 * before. A server that gains the setting later, by moving to a newer
 * ClickHouse, keeps the mutation for them until the statements of
 * getStatement are run on it.
 *
 * Cluster-aware (`runsInClusterMode` left at true), so it reaches every
 * existing install. Idempotent: setting the setting again changes nothing.
 */
export default class LetLightweightDeletesRebuildProjections extends DataMigrationBase {
  public constructor() {
    super("LetLightweightDeletesRebuildProjections");
  }

  public static getStatement(model: AnalyticsBaseModel): string {
    return `ALTER TABLE ${getStorageTableName(model.tableName)}${onClusterClause()} MODIFY SETTING lightweight_mutation_projection_mode = '${LIGHTWEIGHT_DELETE_PROJECTION_MODE}'`;
  }

  // Whether the server has the setting: ClickHouse 24.8 has not.
  public static async serverHasTheSetting(): Promise<boolean> {
    const result: { json: () => Promise<unknown> } =
      await MetricService.executeQuery(
        "SELECT count() AS found FROM system.merge_tree_settings WHERE name = 'lightweight_mutation_projection_mode'",
        MigrationExecuteOptions,
      );
    const json: ClickHouseJsonResult =
      (await result.json()) as ClickHouseJsonResult;

    return Number(json.data?.[0]?.["found"] ?? 0) > 0;
  }

  public override async migrate(): Promise<void> {
    if (
      !(await LetLightweightDeletesRebuildProjections.serverHasTheSetting())
    ) {
      logger.info(
        "LetLightweightDeletesRebuildProjections: this ClickHouse has no lightweight_mutation_projection_mode; the rows of the tables with projections are deleted by the mutation, as before.",
      );
      return;
    }

    const failures: Array<string> = [];

    for (const modelType of getProjectedModels()) {
      const model: AnalyticsBaseModel = new modelType();
      const storageTable: string = getStorageTableName(model.tableName);

      try {
        if (!(await ClickHouseMigrationUtil.tableExists(storageTable))) {
          logger.info(
            `LetLightweightDeletesRebuildProjections: ${storageTable} does not exist; nothing to change.`,
          );
          continue;
        }

        await MetricService.execute(
          LetLightweightDeletesRebuildProjections.getStatement(model),
          MigrationExecuteOptions,
        );

        logger.info(
          `LetLightweightDeletesRebuildProjections: a lightweight DELETE on ${storageTable} now rebuilds its projections.`,
        );
      } catch (err) {
        logger.error(
          `LetLightweightDeletesRebuildProjections: failed on ${storageTable}:`,
        );
        logger.error(err as Error);

        failures.push(
          `${storageTable}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }

    /*
     * Every table is tried before failing. The runner halts the chain here
     * and the next run tries again; a table already set is set again. Until
     * then a delete on a table that is not set is the mutation, as before.
     */
    if (failures.length > 0) {
      throw new Error(
        `LetLightweightDeletesRebuildProjections: could not set ${failures.join("; ")}`,
      );
    }
  }

  public override async rollback(): Promise<void> {
    /*
     * A no-op: with the setting gone, ClickHouse refuses the lightweight
     * DELETE on these tables, and their rows are deleted by the mutation.
     */
    return;
  }
}
