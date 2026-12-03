import DataMigrationBase from "./DataMigrationBase";
import ClickHouseMigrationUtil from "./ClickHouseMigrationUtil";
import DropTtlOnlyDropPartsFromMixedRetentionTables from "./DropTtlOnlyDropPartsFromMixedRetentionTables";
import { ModifyTtlWithoutRewriteOptions } from "./RoundTtlToDayOnMixedRetentionTables";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import ChangeEvent from "Common/Models/AnalyticsModels/ChangeEvent";
import ExceptionInstance from "Common/Models/AnalyticsModels/ExceptionInstance";
import KubernetesCostAllocation from "Common/Models/AnalyticsModels/KubernetesCostAllocation";
import Profile from "Common/Models/AnalyticsModels/Profile";
import ProfileSample from "Common/Models/AnalyticsModels/ProfileSample";
import RumSession from "Common/Models/AnalyticsModels/RumSession";
import SecurityEvent from "Common/Models/AnalyticsModels/SecurityEvent";
import Span from "Common/Models/AnalyticsModels/Span";
import { MigrationExecuteOptions } from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";
import {
  getStorageTableName,
  onClusterClause,
} from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import logger from "Common/Server/Utils/Logger";

type ModelType = { new (): AnalyticsBaseModel };

/*
 * The tables this changes, as models: each gets the TTL its model declares,
 * so a repaired install ends up like a fresh one. All of them partition by
 * the day of the event and stamp each row's retentionDate from a retention
 * set per service, span status, application or cluster.
 */
export const UNPINNED_DAY_PARTITION_MODELS: Array<ModelType> = [
  Span,
  ExceptionInstance,
  Profile,
  ProfileSample,
  SecurityEvent,
  RumSession,
  KubernetesCostAllocation,
  ChangeEvent,
];

/**
 * Lets the day partitions of the event tables whose retention is set per
 * service, span status, application or cluster expire a retention at a
 * time, instead of all together with their longest-lived row (#12219).
 *
 * These tables used to declare `ttl_only_drop_parts = 1` with
 * `TTL retentionDate DELETE`. The setting drops a part only once EVERY row
 * in it has expired, and a day's partition holds every project's rows,
 * merged into a few big parts. So one service keeping traces 90 days, a
 * `traces.byStatus` override keeping errors longer than the rest, a pinned
 * session replay, or a project-wide change marker kept for a year, held
 * every other row of that day on disk for as long, long after it had
 * expired and stopped showing. It is what filled a production disk with
 * logs and metrics (DropTtlOnlyDropPartsFromMixedRetentionTables, which
 * left these tables for later).
 *
 * For each table that exists, ON CLUSTER, on the local storage table:
 *
 *   1. MODIFY TTL to the one the model declares, rounded up to the midnight
 *      after retentionDate (RetentionTtl), so a day's rows of one retention
 *      expire together: one merge that writes only the rows outliving them,
 *      or a part drop for the last. Sent with materialize_ttl_after_modify
 *      = 0 (ModifyTtlWithoutRewriteOptions): by default ClickHouse would
 *      queue a MATERIALIZE TTL that rewrites every part of the table now.
 *   2. MODIFY SETTING ttl_only_drop_parts = 0. ON CLUSTER because a
 *      setting, unlike a TTL, is not replicated through Keeper: every
 *      replica changes its own copy.
 *
 * The TTL goes first. A table left between the two (a run that stopped, a
 * failure) still drops whole parts only, as it did; the other way round it
 * would expire rows one at a time on the old TTL, rewriting each day six
 * or seven times. A table whose TTL change fails keeps its setting too.
 *
 * Both statements are metadata-only: nothing is rewritten when it runs. What
 * it costs comes afterwards, in the background, through TTL merges, which
 * ClickHouse runs two at a time (max_number_of_merges_with_ttl_in_pool) and
 * on one partition at most every merge_with_ttl_timeout (4 hours):
 *
 *   - a day held only by its longest-lived rows is due at once: one merge
 *     reads it and writes only the rows still in retention, freeing the
 *     rest of the day;
 *   - every other day is rewritten once, when its first row reaches its
 *     retentionDate (by the TTL bounds its parts were written with), under
 *     the rounded TTL - which deletes nothing yet, and stores the new bounds;
 *     each day of an install's retention window is rewritten in turn, one a
 *     day, over the length of that window;
 *   - from then on, each retention a day holds costs one merge (that reads
 *     the day and writes the rows that outlive it) or a part drop.
 *
 * Cluster-aware (`runsInClusterMode` left at true): the analytics schema is
 * always a cluster, and a migration that opted out would be baselined and
 * never reach an existing install. Safe to run again, and two runners
 * racing on it is harmless: the same TTL and setting again change nothing,
 * and no mutation is queued either way.
 */
export default class UnpinDayPartitionsFromLongestRetention extends DataMigrationBase {
  public constructor() {
    super("UnpinDayPartitionsFromLongestRetention");
  }

  public static getTtlStatement(model: AnalyticsBaseModel): string {
    return `ALTER TABLE ${getStorageTableName(model.tableName)}${onClusterClause()} MODIFY TTL ${model.ttlExpression}`;
  }

  public static getSettingStatement(model: AnalyticsBaseModel): string {
    return DropTtlOnlyDropPartsFromMixedRetentionTables.getStatement(
      model.tableName,
    );
  }

  public override async migrate(): Promise<void> {
    const failures: Array<string> = [];

    for (const modelType of UNPINNED_DAY_PARTITION_MODELS) {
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
            `UnpinDayPartitionsFromLongestRetention: ${storageTable} does not exist; nothing to change.`,
          );
          continue;
        }

        await MetricService.execute(
          UnpinDayPartitionsFromLongestRetention.getTtlStatement(model),
          ModifyTtlWithoutRewriteOptions,
        );

        await MetricService.execute(
          UnpinDayPartitionsFromLongestRetention.getSettingStatement(model),
          MigrationExecuteOptions,
        );

        logger.info(
          `UnpinDayPartitionsFromLongestRetention: ${storageTable} now expires a retention at a time, rounded up to the day`,
        );
      } catch (err) {
        logger.error(
          `UnpinDayPartitionsFromLongestRetention: failed on ${storageTable}:`,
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
        `UnpinDayPartitionsFromLongestRetention: could not change ${failures.join("; ")}`,
      );
    }
  }

  public override async rollback(): Promise<void> {
    /*
     * Deliberately a no-op. Setting ttl_only_drop_parts again would pin each
     * day to its longest-lived row again, and a re-run of migrate() is
     * idempotent anyway.
     */
    return;
  }
}
