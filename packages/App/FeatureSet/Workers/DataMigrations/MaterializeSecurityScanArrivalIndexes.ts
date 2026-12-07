import DataMigrationBase from "./DataMigrationBase";
import ClickHouseMigrationUtil from "./ClickHouseMigrationUtil";
import { MaterializeInBackgroundOptions } from "./MaterializeAttributeValuesIndex";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Log from "Common/Models/AnalyticsModels/Log";
import NetworkFlow from "Common/Models/AnalyticsModels/NetworkFlow";
import Span from "Common/Models/AnalyticsModels/Span";
import { MigrationExecuteOptions } from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import {
  getStorageTableName,
  onClusterClause,
} from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import logger from "Common/Server/Utils/Logger";
import {
  CREATED_AT_INDEX_NAME,
  INGESTED_AT_INDEX_NAME,
} from "Common/Types/AnalyticsDatabase/ArrivalIndex";
import AnalyticsTableColumn from "Common/Types/AnalyticsDatabase/TableColumn";
import OneUptimeDate from "Common/Types/Date";

type ModelType = { new (): AnalyticsBaseModel };

export interface SecurityScanArrivalIndex {
  modelType: ModelType;
  indexName: string;
}

/*
 * The tables the security scans read by when their rows arrived, and the
 * index of it each one's model declares (ArrivalIndex says why).
 */
export const SECURITY_SCAN_ARRIVAL_INDEXES: Array<SecurityScanArrivalIndex> = [
  { modelType: Log, indexName: CREATED_AT_INDEX_NAME },
  { modelType: Span, indexName: CREATED_AT_INDEX_NAME },
  { modelType: NetworkFlow, indexName: INGESTED_AT_INDEX_NAME },
];

/*
 * The days built, around the day the migration runs. A scan reads at most
 * a day behind (LOG_SCAN_MAX_BACKLOG_IN_HOURS and
 * TELEMETRY_SCAN_MAX_BACKLOG_IN_HOURS), and the hour before its window for
 * the rows that arrive late: up to 25 hours before now. The tables keep a
 * partition a day (toYYYYMMDD of when rows happened) by the server's own
 * time zone, at most 14 hours from UTC, so the UTC days from two before to
 * one after hold every day those 25 hours can fall in.
 */
export const BUILT_DAYS_BEFORE: number = 2;
export const BUILT_DAYS_AFTER: number = 1;

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

function twoDigits(value: number): string {
  return String(value).padStart(2, "0");
}

/**
 * Builds the indexes of when rows arrived that the security scans read by
 * (#12358) - idx_created_at on the logs and spans tables, idx_ingested_at
 * on the network flows table - for the parts of the days the scans read.
 *
 * "Your logs" and the trace and flow scans of "Your OneUptime data" read,
 * every minute, what arrived since their last turn, whenever it happened.
 * The tables are sorted by when rows happened, so each read covered every
 * row of the hour before its window for the few that arrived in it: about
 * 61 times a one-minute window's rows, every minute, for every project that
 * turned a scan on. The index lets each read skip the granules whose rows
 * all arrived outside it. Boot schema-sync
 * (AnalyticsTableManagement.reconcileSkipIndexes) adds the definitions:
 * metadata only, and every part written from then on carries them. The
 * parts already on disk do not, and the big parts of a busy day are not
 * merged again, so the scans would read them whole until the day aged out
 * of the hour they read.
 *
 * What it does, per table:
 *   1. ADD INDEX IF NOT EXISTS - the model's own definition. A no-op after
 *      boot schema-sync; here so a definition boot failed to add is not
 *      taken for done.
 *   2. MATERIALIZE INDEX ... IN PARTITION ID - one mutation for each day
 *      from BUILT_DAYS_BEFORE before to BUILT_DAYS_AFTER after, queued in
 *      the background (MaterializeInBackgroundOptions). It reads the
 *      indexed column of the parts of those days that have no index yet,
 *      once, and writes the index beside it; nothing else is read or
 *      rewritten. Not the whole table, as MaterializeSecurityEventCreatedAtIndex
 *      built the security events': no scan reads further back, older days
 *      age out of what the scans read within a day, and a mutation over
 *      every part of the largest tables is a heavy one. A day with no
 *      partition is a mutation that reads nothing.
 *
 * Cluster-aware (`runsInClusterMode` left at true): the analytics schema is
 * always a cluster, and a migration that opted out would be baselined and
 * never reach an existing install. Every statement targets the local
 * storage table, ON CLUSTER, so every shard indexes its own rows.
 *
 * Safe to run again: the definitions are added only if missing, and a
 * second MATERIALIZE INDEX reads nothing.
 */
export default class MaterializeSecurityScanArrivalIndexes extends DataMigrationBase {
  public constructor() {
    super("MaterializeSecurityScanArrivalIndexes");
  }

  // The model's column that declares the index.
  public static getIndexedColumn(
    model: AnalyticsBaseModel,
    indexName: string,
  ): AnalyticsTableColumn | undefined {
    return model.tableColumns.find((column: AnalyticsTableColumn): boolean => {
      return column.skipIndex?.name === indexName;
    });
  }

  // The IDs of the daily partitions built (toYYYYMMDD), oldest first.
  public static getBuiltPartitionIds(now: Date): Array<string> {
    const ids: Array<string> = [];

    for (let day: number = -BUILT_DAYS_BEFORE; day <= BUILT_DAYS_AFTER; day++) {
      const date: Date = new Date(now.getTime() + day * DAY_IN_MS);

      ids.push(
        `${date.getUTCFullYear()}${twoDigits(date.getUTCMonth() + 1)}${twoDigits(date.getUTCDate())}`,
      );
    }

    return ids;
  }

  public static getAddIndexStatement(data: {
    table: string;
    onCluster: string;
    column: AnalyticsTableColumn;
  }): string {
    return `ALTER TABLE ${data.table}${data.onCluster} ADD INDEX IF NOT EXISTS ${StatementGenerator.toSkipIndexDefinition(data.column)}`;
  }

  public static getMaterializeStatement(data: {
    table: string;
    onCluster: string;
    indexName: string;
    partitionId: string;
  }): string {
    return `ALTER TABLE ${data.table}${data.onCluster} MATERIALIZE INDEX ${data.indexName} IN PARTITION ID '${data.partitionId}'`;
  }

  public override async migrate(): Promise<void> {
    const partitionIds: Array<string> =
      MaterializeSecurityScanArrivalIndexes.getBuiltPartitionIds(
        OneUptimeDate.getCurrentDate(),
      );
    const failures: Array<string> = [];

    for (const { modelType, indexName } of SECURITY_SCAN_ARRIVAL_INDEXES) {
      const model: AnalyticsBaseModel = new modelType();
      const storageTable: string = getStorageTableName(model.tableName);
      const column: AnalyticsTableColumn | undefined =
        MaterializeSecurityScanArrivalIndexes.getIndexedColumn(
          model,
          indexName,
        );

      if (!column) {
        // Every model listed declares its index (a test holds them to it); if one ever stops, there is nothing to build.
        logger.warn(
          `MaterializeSecurityScanArrivalIndexes: ${model.tableName} does not declare ${indexName}; skipping.`,
        );
        continue;
      }

      try {
        /*
         * Boot and the migrate Job both create the analytics tables before
         * data migrations run, from models that already declare the index,
         * so a table that does not exist has nothing to build.
         */
        if (!(await ClickHouseMigrationUtil.tableExists(storageTable))) {
          logger.info(
            `MaterializeSecurityScanArrivalIndexes: ${storageTable} does not exist; nothing to build.`,
          );
          continue;
        }

        await MetricService.execute(
          MaterializeSecurityScanArrivalIndexes.getAddIndexStatement({
            table: storageTable,
            onCluster: onClusterClause(),
            column,
          }),
          MigrationExecuteOptions,
        );

        for (const partitionId of partitionIds) {
          await MetricService.execute(
            MaterializeSecurityScanArrivalIndexes.getMaterializeStatement({
              table: storageTable,
              onCluster: onClusterClause(),
              indexName,
              partitionId,
            }),
            MaterializeInBackgroundOptions,
          );
        }

        logger.info(
          `MaterializeSecurityScanArrivalIndexes: queued the build of ${indexName} on ${storageTable} for the days ${partitionIds.join(", ")}; it runs in the background (system.mutations).`,
        );
      } catch (err) {
        logger.error(
          `MaterializeSecurityScanArrivalIndexes: failed on ${storageTable}:`,
        );
        logger.error(err as Error);

        failures.push(
          `${indexName} on ${storageTable}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }

    /*
     * Every table is tried before failing, and then the migration does fail
     * rather than be recorded as done with a table's recent days left
     * without the index. The runner halts the chain here and the next run
     * retries it; what was queued already is queued again at no cost.
     */
    if (failures.length > 0) {
      throw new Error(
        `MaterializeSecurityScanArrivalIndexes: could not build ${failures.join("; ")}`,
      );
    }
  }

  public override async rollback(): Promise<void> {
    /*
     * Deliberately a no-op. Dropping the indexes would only bring back the
     * scans that read an hour of rows for the minute that arrived, and a
     * re-run of migrate() is idempotent anyway.
     */
    return;
  }
}
