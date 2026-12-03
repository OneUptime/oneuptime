import DataMigrationBase from "./DataMigrationBase";
import ClickHouseMigrationUtil from "./ClickHouseMigrationUtil";
import { ModifyTtlWithoutRewriteOptions } from "./RoundTtlToDayOnMixedRetentionTables";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import NetworkFlow from "Common/Models/AnalyticsModels/NetworkFlow";
import NetworkTrafficUsage from "Common/Models/AnalyticsModels/NetworkTrafficUsage";
import MetricService from "Common/Server/Services/MetricService";
import {
  getStorageTableName,
  onClusterClause,
} from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import logger from "Common/Server/Utils/Logger";

type ModelType = { new (): AnalyticsBaseModel };

/*
 * The tables whose TTL this rounds, as models: each gets the TTL its model
 * declares, so a repaired install ends up like a fresh one.
 */
export const DAY_ROUNDED_NETWORK_TTL_MODELS: Array<ModelType> = [
  NetworkFlow,
  NetworkTrafficUsage,
];

/**
 * Rounds the TTL of the network flow table and of the traffic controllers
 * report up to the first midnight after each row's days are up (#12224;
 * RetentionTtl.fixedRetentionTtlRoundedUpToDay has the expression and the
 * why).
 *
 * Both tables kept each row a fixed number of days to the second, so a
 * day's rows expired across a whole day and ClickHouse rewrote the day's
 * partition every merge_with_ttl_timeout (4 hours) while they did: six
 * times, writing it three times over, on NetworkFlowV1, the largest table
 * of an install that receives flows at volume. Rounded, the rows received
 * on one day expire together, and a part of them is dropped whole. The
 * models declare the new TTL, but boot schema-sync never changes the TTL of
 * a table that exists, so an existing install only gets it from here.
 *
 * Nothing is rewritten when it runs (ModifyTtlWithoutRewriteOptions:
 * materialize_ttl_after_modify = 0). A part written before it keeps the TTL
 * bounds it was written with until its first TTL merge, when its first row
 * reaches its old expiry. That merge applies the rounded TTL, which deletes
 * nothing before the next midnight, so it rewrites the part once and stores
 * the rounded bounds: one rewrite for each day of flows an install holds,
 * spread over the next 30 days, where the old TTL would have done six.
 * Parts written afterwards have the rounded TTL from the start.
 *
 * Neither table gets ttl_only_drop_parts (NetworkFlow and
 * NetworkTrafficUsage say why).
 *
 * Cluster-aware (`runsInClusterMode` left at true): the analytics schema is
 * always a cluster, and a migration that opted out would be baselined and
 * never reach an existing install. It alters the local storage table, ON
 * CLUSTER so every shard does. Safe to run again: the same TTL again
 * changes nothing, and no mutation is queued either way.
 */
export default class RoundTtlToDayOnNetworkTrafficTables extends DataMigrationBase {
  public constructor() {
    super("RoundTtlToDayOnNetworkTrafficTables");
  }

  public static getStatement(model: AnalyticsBaseModel): string {
    return `ALTER TABLE ${getStorageTableName(model.tableName)}${onClusterClause()} MODIFY TTL ${model.ttlExpression}`;
  }

  public override async migrate(): Promise<void> {
    const failures: Array<string> = [];

    for (const modelType of DAY_ROUNDED_NETWORK_TTL_MODELS) {
      const model: AnalyticsBaseModel = new modelType();
      const storageTable: string = getStorageTableName(model.tableName);

      try {
        /*
         * Boot and the migrate Job both create the analytics tables before
         * data migrations run, from models that already declare the rounded
         * TTL, so a table that does not exist has nothing to change.
         */
        if (!(await ClickHouseMigrationUtil.tableExists(storageTable))) {
          logger.info(
            `RoundTtlToDayOnNetworkTrafficTables: ${storageTable} does not exist; nothing to change.`,
          );
          continue;
        }

        await MetricService.execute(
          RoundTtlToDayOnNetworkTrafficTables.getStatement(model),
          ModifyTtlWithoutRewriteOptions,
        );

        logger.info(
          `RoundTtlToDayOnNetworkTrafficTables: rounded the TTL of ${storageTable} up to the day`,
        );
      } catch (err) {
        logger.error(
          `RoundTtlToDayOnNetworkTrafficTables: failed on ${storageTable}:`,
        );
        logger.error(err as Error);

        failures.push(
          `${storageTable}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }

    /*
     * Every table is tried before failing, and then the migration does fail
     * rather than be recorded as done with a table left on the old TTL. The
     * runner halts the chain here and the next run retries it; a table that
     * was changed is simply changed again.
     */
    if (failures.length > 0) {
      throw new Error(
        `RoundTtlToDayOnNetworkTrafficTables: could not round the TTL of ${failures.join("; ")}`,
      );
    }
  }

  public override async rollback(): Promise<void> {
    /*
     * Deliberately a no-op. Going back would only bring the rewrites back -
     * the old TTL deletes the same rows, just sooner - and a re-run of
     * migrate() is idempotent anyway.
     */
    return;
  }
}
