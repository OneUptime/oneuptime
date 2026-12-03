import DataMigrationBase from "./DataMigrationBase";
import ClickHouseMigrationUtil from "./ClickHouseMigrationUtil";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import AnalyticsDatabaseService, {
  MigrationExecuteOptions,
} from "Common/Server/Services/AnalyticsDatabaseService";
import ChangeEventService from "Common/Server/Services/ChangeEventService";
import ExceptionInstanceService from "Common/Server/Services/ExceptionInstanceService";
import KubernetesCostAllocationService from "Common/Server/Services/KubernetesCostAllocationService";
import LogService from "Common/Server/Services/LogService";
import MetricService from "Common/Server/Services/MetricService";
import MutableMetricService from "Common/Server/Services/MutableMetricService";
import ProfileService from "Common/Server/Services/ProfileService";
import RumSessionService from "Common/Server/Services/RumSessionService";
import SecurityEventService from "Common/Server/Services/SecurityEventService";
import SpanService from "Common/Server/Services/SpanService";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import {
  getStorageTableName,
  onClusterClause,
} from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import logger from "Common/Server/Utils/Logger";
import AnalyticsTableColumn from "Common/Types/AnalyticsDatabase/TableColumn";

type KeyColumnService = AnalyticsDatabaseService<AnalyticsBaseModel>;

/*
 * The services of every table that keeps a map's keys beside it: a column a
 * map column names as its mapKeysColumn (attributeKeys, and the Kubernetes
 * cost allocations' labelKeys). A test holds this list to every model that
 * declares one.
 */
export const KEY_COLUMN_SERVICES: Array<KeyColumnService> = [
  LogService,
  SpanService,
  MetricService,
  MutableMetricService,
  ExceptionInstanceService,
  ProfileService,
  RumSessionService,
  SecurityEventService,
  ChangeEventService,
  KubernetesCostAllocationService,
];

// What a column's default reads like in system.columns.
export interface ColumnDefault {
  kind: string;
  expression: string;
}

// Spaces and parentheses aside, as ClickHouse reformats an expression it stores.
const EXPRESSION_NOISE: RegExp = /[\s()]+/g;

/**
 * Lets ClickHouse fill attributeKeys (and labelKeys) from the map they keep
 * the keys of, when a row leaves them out (#12226):
 *
 *   attributeKeys Array(String) DEFAULT mapKeys(attributes)
 *
 * on the local table and on its Distributed wrapper, for every table whose
 * model keeps a map's keys beside it (KEY_COLUMN_SERVICES). Rows sent the
 * keys twice - once as the map's, once as this column - which is a fifth to
 * almost a third of each row's bytes on the rows ingest builds. With the
 * DEFAULT in place everywhere, writers can stop sending the column (the
 * release after this one); a row that still sends it stores what it sent.
 *
 * Metadata only. A MODIFY COLUMN that changes nothing but the DEFAULT
 * rewrites no part and queues no mutation; the type, the codec, the skip
 * index on the column (idx_attribute_keys, which the attribute filters
 * read) and every value already stored stay as they are. Measured on
 * ClickHouse 24.8 and 26.7.
 *
 * Both tables, because an INSERT through the Distributed wrapper that leaves
 * the column out is filled from the WRAPPER's default before the row reaches
 * a shard: with the DEFAULT on the local table alone, such a row is stored
 * with no keys at all, and its keys are never found by a filter.
 *
 * Boot schema-sync does not do this: it adds missing columns, skip indexes
 * and projections, and leaves an existing column's DEFAULT alone. A new
 * install gets the DEFAULT from CREATE TABLE (the model declares it, and the
 * wrapper is created AS the local table); this brings an existing one to the
 * same. A column missing altogether is added with the DEFAULT, as boot
 * would.
 *
 * Cluster-aware (`runsInClusterMode` left at true): the analytics schema is
 * always a cluster, and a migration that opted out would be baselined and
 * never reach an existing install. Every statement is ON CLUSTER. Safe to run
 * again, and twice at once: each step is IF NOT EXISTS or a re-statement of
 * the same DEFAULT, and a column that already has it is left alone.
 */
export default class DefaultAttributeKeysToMapKeys extends DataMigrationBase {
  public constructor() {
    super("DefaultAttributeKeysToMapKeys");
  }

  /*
   * The columns of a model that keep a map column's keys (its
   * mapKeysColumn), each with the DEFAULT the model declares for it.
   */
  public static getKeyColumns(
    model: AnalyticsBaseModel,
  ): Array<AnalyticsTableColumn> {
    const keyColumnNames: Set<string> = new Set<string>();

    for (const column of model.tableColumns) {
      if (column.mapKeysColumn) {
        keyColumnNames.add(column.mapKeysColumn);
      }
    }

    return model.tableColumns.filter(
      (column: AnalyticsTableColumn): boolean => {
        return (
          keyColumnNames.has(column.key) &&
          column.defaultExpression !== undefined
        );
      },
    );
  }

  /*
   * The Distributed wrapper's column, when it has none: the type and DEFAULT
   * of the local one. No codec or index - the wrapper stores nothing.
   */
  public static getDistributedAddColumnStatement(
    model: AnalyticsBaseModel,
    column: AnalyticsTableColumn,
  ): string {
    return `ALTER TABLE ${model.tableName}${onClusterClause()} ADD COLUMN IF NOT EXISTS ${column.key} Array(String)${StatementGenerator.toDefaultExpressionClause(column)}`;
  }

  // Metadata-only: the type, codec, index and the values already written stay.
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
    const failures: Array<string> = [];

    for (const service of KEY_COLUMN_SERVICES) {
      const model: AnalyticsBaseModel = service.model;
      const columns: Array<AnalyticsTableColumn> =
        DefaultAttributeKeysToMapKeys.getKeyColumns(model);

      if (columns.length === 0) {
        /*
         * Every model listed declares one (a test holds them to it); if one
         * ever stops, there is nothing to set on its tables, and halting
         * every later migration over it would be the wrong trade.
         */
        logger.warn(
          `DefaultAttributeKeysToMapKeys: ${model.tableName} declares no map keys column with a DEFAULT; skipping.`,
        );
        continue;
      }

      for (const table of [
        getStorageTableName(model.tableName),
        model.tableName,
      ]) {
        const isStorageTable: boolean = table !== model.tableName;

        try {
          /*
           * Boot and the migrate Job create the analytics tables before data
           * migrations run, from models that already declare the DEFAULT, so
           * a table that does not exist has nothing to set.
           */
          if (!(await ClickHouseMigrationUtil.tableExists(table))) {
            logger.info(
              `DefaultAttributeKeysToMapKeys: ${table} does not exist; nothing to set.`,
            );
            continue;
          }

          for (const column of columns) {
            const found: ColumnDefault | null =
              await ClickHouseMigrationUtil.getColumnDefault(table, column.key);

            if (!found) {
              if (isStorageTable) {
                // ADD COLUMN IF NOT EXISTS ... DEFAULT, then its skip index.
                await service.addColumnInDatabase(column);
              } else {
                await service.execute(
                  DefaultAttributeKeysToMapKeys.getDistributedAddColumnStatement(
                    model,
                    column,
                  ),
                  MigrationExecuteOptions,
                );
              }

              logger.info(
                `DefaultAttributeKeysToMapKeys: added ${table}.${column.key} with its DEFAULT.`,
              );
              continue;
            }

            if (DefaultAttributeKeysToMapKeys.hasModelDefault(found, column)) {
              continue;
            }

            await service.execute(
              DefaultAttributeKeysToMapKeys.getSetDefaultStatement(
                table,
                column,
              ),
              MigrationExecuteOptions,
            );

            logger.info(
              `DefaultAttributeKeysToMapKeys: ${table}.${column.key} now defaults to ${column.defaultExpression} (it had ${found.kind ? `${found.kind} ${found.expression}` : "no default"}).`,
            );
          }
        } catch (err) {
          logger.error(`DefaultAttributeKeysToMapKeys: failed on ${table}:`);
          logger.error(err as Error);

          failures.push(
            `${table}: ${err instanceof Error ? err.message : String(err)}`,
          );
        }
      }
    }

    /*
     * Every table is tried before failing, and then the migration does fail
     * rather than be recorded as done with a table that would store rows
     * without their keys once writers stop sending them. The runner stops
     * the chain here and the next run tries again; a table already done is
     * not done twice.
     */
    if (failures.length > 0) {
      throw new Error(
        `DefaultAttributeKeysToMapKeys: could not set the DEFAULT on ${failures.join("; ")}`,
      );
    }
  }

  public override async rollback(): Promise<void> {
    /*
     * Deliberately a no-op. The DEFAULT changes no stored value, and a
     * re-run of migrate() is safe anyway.
     */
    return;
  }
}
