import DataMigrationBase from "./DataMigrationBase";
import ClickHouseMigrationUtil from "./ClickHouseMigrationUtil";
import { ModifyTtlWithoutRewriteOptions } from "./RoundTtlToDayOnMixedRetentionTables";
import UnpinDayPartitionsFromLongestRetention from "./UnpinDayPartitionsFromLongestRetention";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import AuditLog from "Common/Models/AnalyticsModels/AuditLog";
import MetricItemAggMV1mByContainer from "Common/Models/AnalyticsModels/MetricItemAggMV1mByContainer";
import MetricItemAggMV1mByHostV2 from "Common/Models/AnalyticsModels/MetricItemAggMV1mByHostV2";
import MetricItemAggMV1mByK8sCluster from "Common/Models/AnalyticsModels/MetricItemAggMV1mByK8sCluster";
import MetricItemAggMV1mByService from "Common/Models/AnalyticsModels/MetricItemAggMV1mByService";
import { MigrationExecuteOptions } from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";
import { getStorageTableName } from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import logger from "Common/Server/Utils/Logger";

type ModelType = { new (): AnalyticsBaseModel };

/*
 * The tables this changes, as models: each gets the TTL its model declares,
 * so a repaired install ends up like a fresh one. All of them partition by
 * month and stamp each row's retentionDate from a retention set per
 * project (the audit log) or per service (the metric rollups).
 */
export const UNPINNED_MONTH_PARTITION_MODELS: Array<ModelType> = [
  AuditLog,
  MetricItemAggMV1mByService,
  MetricItemAggMV1mByHostV2,
  MetricItemAggMV1mByK8sCluster,
  MetricItemAggMV1mByContainer,
];

/**
 * Lets the month partitions of the audit log and of the per-service, -host,
 * -Kubernetes-cluster and -container minute rollups of metrics expire a
 * retention a day at a time, instead of all together with their
 * longest-lived row (#12222).
 *
 * These tables declared `ttl_only_drop_parts = 1` with
 * `TTL retentionDate DELETE`. The setting drops a part only once EVERY row
 * in it has expired, and a month's partition merges into a few parts that
 * span the month, holding every project's audit entries - kept for the
 * project's retention, 7 to 180 days - or every service's metric buckets.
 * So a 7-day audit entry recorded on the 1st stayed on disk until the end
 * of its month plus the longest retention any project's entry of that
 * month had: up to 180 days more on a shared cluster. Reads never showed
 * it (retentionDate >= now()); the cost was disk.
 *
 * The partition key stays: PARTITION BY cannot change in place, and
 * recreating the tables would move every row. For each table that exists,
 * ON CLUSTER, on the local storage table, as UnpinDayPartitionsFromLongestRetention
 * does for the day-partitioned tables:
 *
 *   1. MODIFY TTL to the one the model declares, rounded up to the midnight
 *      after retentionDate (RetentionTtl), so a day's rows of one retention
 *      expire together, in one merge that writes only the rows outliving
 *      them. Sent with materialize_ttl_after_modify = 0
 *      (ModifyTtlWithoutRewriteOptions): by default ClickHouse would queue a
 *      MATERIALIZE TTL that rewrites every part of the table now.
 *   2. MODIFY SETTING ttl_only_drop_parts = 0. ON CLUSTER because a
 *      setting, unlike a TTL, is not replicated through Keeper: every
 *      replica changes its own copy.
 *
 * The TTL goes first. A table left between the two (a run that stopped, a
 * failure) still drops whole parts only, as it did; the other way round it
 * would expire rows one at a time on the old TTL, rewriting the month every
 * merge_with_ttl_timeout (4 hours) while its rows expire. A table whose TTL
 * change fails keeps its setting too.
 *
 * Both statements are metadata-only: nothing is rewritten when it runs. What
 * it costs comes afterwards, in the background, through TTL merges, which
 * ClickHouse runs two at a time (max_number_of_merges_with_ttl_in_pool) and
 * on one partition at most every merge_with_ttl_timeout:
 *
 *   - a month held only by its longest-lived rows is due at once: one merge
 *     reads it and writes only the rows still in retention;
 *   - every other month is rewritten once, when its first row reaches its
 *     retentionDate (by the TTL bounds its parts were written with), under
 *     the rounded TTL, which stores the new bounds;
 *   - from then on, a month whose rows are expiring costs one merge a day -
 *     the day's expired rows - as MetricItemAggMV1m already does, until its
 *     last rows go as a part drop.
 *
 * These tables are small: the audit log is low-volume, and a rollup holds
 * one row per series and minute.
 *
 * Cluster-aware (`runsInClusterMode` left at true): the analytics schema is
 * always a cluster, and a migration that opted out would be baselined and
 * never reach an existing install. Safe to run again, and two runners
 * racing on it is harmless: the same TTL and setting again change nothing,
 * and no mutation is queued either way.
 */
export default class UnpinMonthPartitionsFromLongestRetention extends DataMigrationBase {
  public constructor() {
    super("UnpinMonthPartitionsFromLongestRetention");
  }

  public static getTtlStatement(model: AnalyticsBaseModel): string {
    return UnpinDayPartitionsFromLongestRetention.getTtlStatement(model);
  }

  public static getSettingStatement(model: AnalyticsBaseModel): string {
    return UnpinDayPartitionsFromLongestRetention.getSettingStatement(model);
  }

  public override async migrate(): Promise<void> {
    const failures: Array<string> = [];

    for (const modelType of UNPINNED_MONTH_PARTITION_MODELS) {
      const model: AnalyticsBaseModel = new modelType();
      const storageTable: string = getStorageTableName(model.tableName);

      try {
        /*
         * Boot and the migrate Job both create the analytics tables before
         * data migrations run, from models that already declare the new TTL
         * and no setting, so a table that does not exist has nothing to
         * change.
         */
        if (!(await ClickHouseMigrationUtil.tableExists(storageTable))) {
          logger.info(
            `UnpinMonthPartitionsFromLongestRetention: ${storageTable} does not exist; nothing to change.`,
          );
          continue;
        }

        await MetricService.execute(
          UnpinMonthPartitionsFromLongestRetention.getTtlStatement(model),
          ModifyTtlWithoutRewriteOptions,
        );

        await MetricService.execute(
          UnpinMonthPartitionsFromLongestRetention.getSettingStatement(model),
          MigrationExecuteOptions,
        );

        logger.info(
          `UnpinMonthPartitionsFromLongestRetention: ${storageTable} now expires rows a day at a time, no longer with the longest-lived row of their month`,
        );
      } catch (err) {
        logger.error(
          `UnpinMonthPartitionsFromLongestRetention: failed on ${storageTable}:`,
        );
        logger.error(err as Error);

        failures.push(
          `${storageTable}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }

    /*
     * Every table is tried before failing, and then the migration does fail:
     * a migration that returns is recorded as done for good, and a table
     * left as it was keeps its expired rows on disk. The runner halts the
     * chain here and the next run retries it; tables that were changed are
     * simply changed again. A slow cluster does not count as a failure
     * (MigrationExecuteOptions waits for the DDL, then leaves it queued).
     */
    if (failures.length > 0) {
      throw new Error(
        `UnpinMonthPartitionsFromLongestRetention: could not change ${failures.join("; ")}`,
      );
    }
  }

  public override async rollback(): Promise<void> {
    /*
     * Deliberately a no-op. Setting ttl_only_drop_parts again would pin each
     * month to its longest-lived row again, and a re-run of migrate() is
     * idempotent anyway.
     */
    return;
  }
}
