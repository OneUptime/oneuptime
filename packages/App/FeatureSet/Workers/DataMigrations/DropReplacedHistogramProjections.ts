import DataMigrationBase from "./DataMigrationBase";
import ClickHouseMigrationUtil from "./ClickHouseMigrationUtil";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Log from "Common/Models/AnalyticsModels/Log";
import Span from "Common/Models/AnalyticsModels/Span";
import {
  ClickhouseExecuteOptions,
  MigrationExecuteOptions,
} from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";
import {
  getStorageTableName,
  onClusterClause,
} from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import logger from "Common/Server/Utils/Logger";

type ModelType = { new (): AnalyticsBaseModel };

export interface ReplacedProjection {
  modelType: ModelType;
  // The projection as an earlier release declared it.
  name: string;
  // What the model declares instead: it answers every read the old one did.
  replacedBy: string;
}

/*
 * The minute histograms of logs and spans that 4e6e3e60e6a (#11743) widened
 * under a new name: the log one gained the service, the span one whether a
 * span is an entry span and whether it has an exception. Boot schema-sync
 * (TableManegement.reconcileProjections) added the new ones to every
 * existing table, and only adds, so the old ones stayed beside them.
 */
export const REPLACED_HISTOGRAM_PROJECTIONS: Array<ReplacedProjection> = [
  {
    modelType: Log,
    name: "proj_severity_histogram",
    replacedBy: "proj_severity_histogram_v2",
  },
  {
    modelType: Span,
    name: "proj_hist_by_minute",
    replacedBy: "proj_hist_by_minute_v2",
  },
];

/*
 * The drop returns once the projection is out of the table's metadata, and
 * leaves taking its files out of each part to the mutation ClickHouse
 * queues for it (alter_sync = 0). By default the ALTER waits for that
 * mutation, and ON CLUSTER each host's DDL queue, which runs one statement
 * at a time, would wait with it: every later DDL, of this run and of boot,
 * would queue behind the mutation on the largest tables of the install.
 */
export const DropProjectionWithoutWaitingOptions: ClickhouseExecuteOptions = {
  ...MigrationExecuteOptions,
  clickhouseSettings: {
    ...MigrationExecuteOptions.clickhouseSettings,
    alter_sync: "0",
  },
};

/**
 * Drops the log and span minute histogram projections a release replaced,
 * from the installs that still build them beside their replacements
 * (#12223).
 *
 * Every insert into LogItemV3 and SpanItemV3 builds each projection the
 * table has, and every merge merges them, so an install created before
 * 4e6e3e60e6a builds both histograms on its two largest tables, and a
 * fresh install builds one. On a log table with 4.3M rows, 50 services
 * and the old projection beside the new one, inserts took 2% more CPU and
 * merges 5% more; deletes on these tables rebuild it too.
 *
 * What reads lose: ClickHouse answers a histogram from the smallest
 * projection that can, and the old ones are smaller. The old log one has
 * no service: it holds a row per minute and severity where the new one
 * holds one per service as well. After the drop a project-wide log
 * histogram reads the new one, as on a fresh install: for a project of 500
 * services logging every minute, 2.2M rows and 39 ms for a day instead of
 * 6K rows and 8 ms, 15M rows and 122 ms for a week instead of 21 ms. The
 * new span one holds up to four rows for each of the old one's (an entry
 * span or not, with an exception or not). A log histogram of one service,
 * and a count of entry spans, read the new projections already: the old
 * ones cannot answer them.
 *
 * For each table, on its local storage table, ON CLUSTER:
 *
 *   - a table that does not exist, or no longer has the old projection
 *     (a fresh install, or a run that got this far), is left alone: a
 *     DROP PROJECTION IF EXISTS of a projection that is not there still
 *     queues a mutation that touches every part;
 *   - a table without the replacement keeps the old projection, which is
 *     then the one its histograms read: boot adds the replacement before
 *     data migrations run, so this happens only when that failed, and the
 *     boot after says so (reconcileProjections warns about every projection
 *     a model does not declare);
 *   - otherwise ALTER TABLE ... DROP PROJECTION IF EXISTS, sent without
 *     waiting for its mutation (DropProjectionWithoutWaitingOptions).
 *
 * The drop rewrites no data. The projection leaves the metadata at once,
 * so no insert or merge builds it from then on and no read can choose it.
 * The mutation then hard-links each wide part into a copy without the
 * projection's files, and rewrites a compact part (one under
 * min_bytes_for_wide_part, 10 MiB by default) whole.
 *
 * Cluster-aware (`runsInClusterMode` left at true): the analytics schema is
 * always a cluster, and a migration that opted out would be baselined and
 * never reach an existing install. Every table is tried before it fails;
 * running it again drops what is left.
 */
export default class DropReplacedHistogramProjections extends DataMigrationBase {
  public constructor() {
    super("DropReplacedHistogramProjections");
  }

  public static getStatement(replaced: ReplacedProjection): string {
    return `ALTER TABLE ${getStorageTableName(new replaced.modelType().tableName)}${onClusterClause()} DROP PROJECTION IF EXISTS ${replaced.name}`;
  }

  public override async migrate(): Promise<void> {
    const failures: Array<string> = [];

    for (const replaced of REPLACED_HISTOGRAM_PROJECTIONS) {
      const storageTable: string = getStorageTableName(
        new replaced.modelType().tableName,
      );

      try {
        if (!(await ClickHouseMigrationUtil.tableExists(storageTable))) {
          logger.info(
            `DropReplacedHistogramProjections: ${storageTable} does not exist; nothing to drop.`,
          );
          continue;
        }

        const projections: Array<string> =
          await ClickHouseMigrationUtil.getProjectionNames(storageTable);

        if (!projections.includes(replaced.name)) {
          logger.info(
            `DropReplacedHistogramProjections: ${storageTable} has no ${replaced.name}; nothing to drop.`,
          );
          continue;
        }

        if (!projections.includes(replaced.replacedBy)) {
          logger.warn(
            `DropReplacedHistogramProjections: ${storageTable} has no ${replaced.replacedBy}, so ${replaced.name} is kept: its histograms still read it.`,
          );
          continue;
        }

        await MetricService.execute(
          DropReplacedHistogramProjections.getStatement(replaced),
          DropProjectionWithoutWaitingOptions,
        );

        logger.info(
          `DropReplacedHistogramProjections: dropped ${replaced.name} from ${storageTable}; ${replaced.replacedBy} answers its reads, and ClickHouse takes its files out of each part in the background`,
        );
      } catch (err) {
        logger.error(
          `DropReplacedHistogramProjections: failed on ${storageTable}:`,
        );
        logger.error(err as Error);

        failures.push(
          `${storageTable}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }

    /*
     * A migration that returns is recorded as done for good, and a table
     * left with its old projection builds it on every insert from then on.
     * Failing halts the chain here, and the next run retries it.
     */
    if (failures.length > 0) {
      throw new Error(
        `DropReplacedHistogramProjections: could not drop from ${failures.join("; ")}`,
      );
    }
  }

  public override async rollback(): Promise<void> {
    /*
     * Deliberately a no-op: adding the old projections back would cost every
     * insert again, and a re-run of migrate() drops only what is left.
     */
    return;
  }
}
