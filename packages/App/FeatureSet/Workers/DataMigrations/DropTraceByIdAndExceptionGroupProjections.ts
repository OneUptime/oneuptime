import DataMigrationBase from "./DataMigrationBase";
import ClickHouseMigrationUtil from "./ClickHouseMigrationUtil";
import { DropProjectionWithoutWaitingOptions } from "./DropReplacedHistogramProjections";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import ExceptionInstance from "Common/Models/AnalyticsModels/ExceptionInstance";
import Span from "Common/Models/AnalyticsModels/Span";
import MetricService from "Common/Server/Services/MetricService";
import {
  getStorageTableName,
  onClusterClause,
} from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import logger from "Common/Server/Utils/Logger";

type ModelType = { new (): AnalyticsBaseModel };

export interface UnreadProjection {
  modelType: ModelType;
  // The projection as an earlier release declared it.
  name: string;
}

/*
 * The two projections no read can use (#12231). ClickHouse reads a
 * projection only for a query it can answer whole:
 *
 *   - proj_trace_by_id held 10 columns of every span, sorted by project,
 *     trace and start time, for reading a trace. Every read of a trace
 *     reads more than those 10. Each read the app builds of spans is held
 *     to the retention filter (`retentionDate >= now()`, getReadFilter),
 *     and so is each by-trace read written by hand. The trace page reads
 *     the span's end, kind, nanosecond times and pod as well. A trace's
 *     spans are found through idx_trace_id instead, as they always were.
 *   - proj_exception_group held a count and the last time of each
 *     project's service, fingerprint and type, over all time. Every read
 *     of exceptions asks for a window of time, and is held to the
 *     retention filter: neither is in it.
 */
export const UNREAD_PROJECTIONS: Array<UnreadProjection> = [
  { modelType: Span, name: "proj_trace_by_id" },
  { modelType: ExceptionInstance, name: "proj_exception_group" },
];

/**
 * Drops the span table's proj_trace_by_id and the exception table's
 * proj_exception_group from the installs that still build them (#12231).
 *
 * No read uses either (UNREAD_PROJECTIONS says why), yet ClickHouse builds
 * each into every part: every insert sorts a copy of its rows and writes
 * its files, every merge merges them, and every delete rebuilds them. The
 * span one is a second copy of 10 columns of the largest table.
 * ClickHouse's query log over the ClickHouse suites that read spans and
 * exceptions showed no read choosing either.
 *
 * For each table, on its local storage table, ON CLUSTER:
 *
 *   - a table that does not exist, or no longer has the projection (a
 *     fresh install, or a run that got this far), is left alone: a DROP
 *     PROJECTION IF EXISTS of a projection that is not there still queues
 *     a mutation that touches every part;
 *   - otherwise ALTER TABLE ... DROP PROJECTION IF EXISTS, sent without
 *     waiting for its mutation (DropProjectionWithoutWaitingOptions), as
 *     DropReplacedHistogramProjections drops the histograms it replaced.
 *
 * The drop rewrites no data. The projection leaves the metadata at once,
 * so no insert or merge builds it from then on. The mutation then
 * hard-links each wide part into a copy without the projection's files,
 * and rewrites a compact part (one under min_bytes_for_wide_part, 10 MiB
 * by default) whole.
 *
 * Cluster-aware (`runsInClusterMode` left at true): the analytics schema is
 * always a cluster, and a migration that opted out would be baselined and
 * never reach an existing install. Every table is tried before it fails;
 * running it again drops what is left.
 */
export default class DropTraceByIdAndExceptionGroupProjections extends DataMigrationBase {
  public constructor() {
    super("DropTraceByIdAndExceptionGroupProjections");
  }

  public static getStatement(unread: UnreadProjection): string {
    return `ALTER TABLE ${getStorageTableName(new unread.modelType().tableName)}${onClusterClause()} DROP PROJECTION IF EXISTS ${unread.name}`;
  }

  public override async migrate(): Promise<void> {
    const failures: Array<string> = [];

    for (const unread of UNREAD_PROJECTIONS) {
      const storageTable: string = getStorageTableName(
        new unread.modelType().tableName,
      );

      try {
        if (!(await ClickHouseMigrationUtil.tableExists(storageTable))) {
          logger.info(
            `DropTraceByIdAndExceptionGroupProjections: ${storageTable} does not exist; nothing to drop.`,
          );
          continue;
        }

        const projections: Array<string> =
          await ClickHouseMigrationUtil.getProjectionNames(storageTable);

        if (!projections.includes(unread.name)) {
          logger.info(
            `DropTraceByIdAndExceptionGroupProjections: ${storageTable} has no ${unread.name}; nothing to drop.`,
          );
          continue;
        }

        await MetricService.execute(
          DropTraceByIdAndExceptionGroupProjections.getStatement(unread),
          DropProjectionWithoutWaitingOptions,
        );

        logger.info(
          `DropTraceByIdAndExceptionGroupProjections: dropped ${unread.name} from ${storageTable}; no read used it, and ClickHouse takes its files out of each part in the background`,
        );
      } catch (err) {
        logger.error(
          `DropTraceByIdAndExceptionGroupProjections: failed on ${storageTable}:`,
        );
        logger.error(err as Error);

        failures.push(
          `${storageTable}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }

    /*
     * A migration that returns is recorded as done for good, and a table
     * left with the projection builds it on every insert from then on.
     * Failing halts the chain here, and the next run retries it.
     */
    if (failures.length > 0) {
      throw new Error(
        `DropTraceByIdAndExceptionGroupProjections: could not drop from ${failures.join("; ")}`,
      );
    }
  }

  public override async rollback(): Promise<void> {
    /*
     * Deliberately a no-op: adding the projections back would cost every
     * insert again for no read, and a re-run of migrate() drops only what
     * is left.
     */
    return;
  }
}
