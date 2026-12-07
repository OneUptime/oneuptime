import DataMigrationBase from "./DataMigrationBase";
import ClickHouseMigrationUtil from "./ClickHouseMigrationUtil";
import { MaterializeInBackgroundOptions } from "./MaterializeAttributeValuesIndex";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import ExceptionInstance from "Common/Models/AnalyticsModels/ExceptionInstance";
import Log from "Common/Models/AnalyticsModels/Log";
import Metric from "Common/Models/AnalyticsModels/Metric";
import Span from "Common/Models/AnalyticsModels/Span";
import { MigrationExecuteOptions } from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import {
  getStorageTableName,
  onClusterClause,
} from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import logger from "Common/Server/Utils/Logger";
import { ATTRIBUTE_MAP_KEYS_INDEX_NAME } from "Common/Types/AnalyticsDatabase/AttributeMapKeysIndex";
import AnalyticsTableColumn, {
  SkipIndex,
} from "Common/Types/AnalyticsDatabase/TableColumn";

type ModelType = { new (): AnalyticsBaseModel };

// The tables whose models declare idx_attribute_map_keys (AttributeMapKeysIndex).
export const ATTRIBUTE_MAP_KEYS_INDEX_MODELS: Array<ModelType> = [
  Log,
  Span,
  Metric,
  ExceptionInstance,
];

/**
 * Builds idx_attribute_map_keys - the bloom filter over the attribute map's
 * own keys - for the rows an install already has (#12623, step 1). Step 2
 * moves the reads that name a key from `attributeKeys` to the map, and
 * must find the index on every part: a part without it is read whole by a
 * filter on a rare key, which no longer has `attributeKeys` to prune by.
 *
 * Boot schema-sync (reconcileSkipIndexes) adds the index DEFINITION to an
 * existing table: metadata only. Parts written from then on carry it, and a
 * merge gives it to the parts it merges, but the parts of a day that is
 * over are rarely merged again. So, per table:
 *   1. ADD INDEX IF NOT EXISTS - the model's own definition. A no-op after
 *      boot; here so a definition boot failed to add is not taken for done.
 *   2. MATERIALIZE INDEX - a mutation queued in the background
 *      (MaterializeInBackgroundOptions), beside the merges. It reads each
 *      part's `attributes` once and writes the index next to it; no column
 *      is rewritten. A part that already has the index is not read again.
 *
 * What it costs, measured on the Log model's table with 2M lines of 17
 * attributes each, on 4 cores:
 *   - the build: 1.1 s on ClickHouse 26.7.38.18 (1.06 s of CPU) and 0.9 s on
 *     24.8.14.39, reading the `attributes` column once (60 and 32 MB
 *     compressed) and nothing else. At that rate a billion lines take about
 *     9 minutes of one core.
 *   - until `attributeKeys` is dropped (step 3) the tables carry both key
 *     indexes: inserts took 2.6% (26.7) to 5.5% (24.8) more CPU, merges no
 *     measurable more, and the table 0.6 to 0.8% more bytes on disk, under
 *     half a byte a line.
 *
 * Cluster-aware (`runsInClusterMode` left at true): both statements target
 * the local storage table, ON CLUSTER, so every shard indexes its own rows.
 * Safe to run again: the definition is added only if missing, and a second
 * MATERIALIZE INDEX reads nothing.
 */
export default class MaterializeAttributeMapKeysIndex extends DataMigrationBase {
  public constructor() {
    super("MaterializeAttributeMapKeysIndex");
  }

  // The model's attributes column and the index it declares, if it does.
  public static getIndexedColumn(
    model: AnalyticsBaseModel,
  ): { column: AnalyticsTableColumn; index: SkipIndex } | undefined {
    for (const column of model.tableColumns) {
      const index: SkipIndex | undefined = column
        .getSkipIndexes()
        .find((each: SkipIndex): boolean => {
          return each.name === ATTRIBUTE_MAP_KEYS_INDEX_NAME;
        });

      if (index) {
        return { column, index };
      }
    }

    return undefined;
  }

  public static getAddIndexStatement(
    model: AnalyticsBaseModel,
    column: AnalyticsTableColumn,
    index: SkipIndex,
  ): string {
    return `ALTER TABLE ${getStorageTableName(model.tableName)}${onClusterClause()} ADD INDEX IF NOT EXISTS ${StatementGenerator.toSkipIndexDefinition(column, index)}`;
  }

  public static getMaterializeStatement(model: AnalyticsBaseModel): string {
    return `ALTER TABLE ${getStorageTableName(model.tableName)}${onClusterClause()} MATERIALIZE INDEX ${ATTRIBUTE_MAP_KEYS_INDEX_NAME}`;
  }

  public override async migrate(): Promise<void> {
    const failures: Array<string> = [];

    for (const modelType of ATTRIBUTE_MAP_KEYS_INDEX_MODELS) {
      const model: AnalyticsBaseModel = new modelType();
      const storageTable: string = getStorageTableName(model.tableName);
      const indexed:
        | { column: AnalyticsTableColumn; index: SkipIndex }
        | undefined = MaterializeAttributeMapKeysIndex.getIndexedColumn(model);

      if (!indexed) {
        // Every model listed declares it (a test holds them to it).
        logger.warn(
          `MaterializeAttributeMapKeysIndex: ${model.tableName} does not declare ${ATTRIBUTE_MAP_KEYS_INDEX_NAME}; skipping.`,
        );
        continue;
      }

      try {
        // Boot creates the tables from models that declare the index first.
        if (!(await ClickHouseMigrationUtil.tableExists(storageTable))) {
          logger.info(
            `MaterializeAttributeMapKeysIndex: ${storageTable} does not exist; nothing to build.`,
          );
          continue;
        }

        await MetricService.execute(
          MaterializeAttributeMapKeysIndex.getAddIndexStatement(
            model,
            indexed.column,
            indexed.index,
          ),
          MigrationExecuteOptions,
        );

        await MetricService.execute(
          MaterializeAttributeMapKeysIndex.getMaterializeStatement(model),
          MaterializeInBackgroundOptions,
        );

        logger.info(
          `MaterializeAttributeMapKeysIndex: queued the build of ${ATTRIBUTE_MAP_KEYS_INDEX_NAME} on ${storageTable}; it runs in the background (system.mutations).`,
        );
      } catch (err) {
        logger.error(
          `MaterializeAttributeMapKeysIndex: failed on ${storageTable}:`,
        );
        logger.error(err as Error);

        failures.push(
          `${storageTable}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }

    /*
     * Every table is tried before failing; then the migration fails rather
     * than be recorded as done with a table left without the index on its
     * older rows. The next run retries; a table already queued costs nothing.
     */
    if (failures.length > 0) {
      throw new Error(
        `MaterializeAttributeMapKeysIndex: could not build ${ATTRIBUTE_MAP_KEYS_INDEX_NAME} on ${failures.join("; ")}`,
      );
    }
  }

  public override async rollback(): Promise<void> {
    /*
     * Deliberately a no-op: nothing depends on the index before step 2,
     * and a re-run of migrate() is idempotent anyway.
     */
    return;
  }
}
