import DataMigrationBase from "./DataMigrationBase";
import ClickHouseMigrationUtil from "./ClickHouseMigrationUtil";
import { MaterializeInBackgroundOptions } from "./MaterializeAttributeValuesIndex";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import RumSession, {
  RUM_SESSION_ID_INDEX_NAME,
} from "Common/Models/AnalyticsModels/RumSession";
import { MigrationExecuteOptions } from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import {
  getStorageTableName,
  onClusterClause,
} from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import logger from "Common/Server/Utils/Logger";
import AnalyticsTableColumn from "Common/Types/AnalyticsDatabase/TableColumn";

/**
 * Builds idx_session_id_v2 - the session headers' bloom filter of sessionId
 * at a 0.1% false-positive rate (RumSession, #12537) - for the parts an
 * install already has.
 *
 * Every read of sessions by id goes through it: a page of the session list
 * groups only its own sessions (`sessionId IN (<the page's ids>)`, #12248),
 * the player reads one session's header, and a narrowed list keeps the
 * sessions its semi-join found. The table is sorted by start time, so the
 * key cannot find a session by its id; only the filter can. At the 1% rate
 * of idx_session_id, the index before it, a granule holding none of k ids
 * still passes with a chance of about 1 - 0.99^k: a fifth of a week's
 * granules for a page of 20, nearly all of them for a page of 200, and
 * each one that passes has its sessionId column read and searched.
 *
 * Boot schema-sync (AnalyticsTableManagement.reconcileSkipIndexes) adds the
 * index DEFINITION from the model: metadata only, and every part written
 * from then on carries it. This builds it for the parts already on disk.
 *
 * What it does:
 *   1. ADD INDEX IF NOT EXISTS - the model's own definition. A no-op after
 *      boot schema-sync; here so a definition boot failed to add is not
 *      taken for done.
 *   2. MATERIALIZE INDEX - a mutation queued in the background
 *      (MaterializeInBackgroundOptions). It reads the sessionId column of
 *      every part that has no index yet, once, and writes the index beside
 *      it; nothing else is read or rewritten.
 *
 * It leaves idx_session_id where an install has it. ClickHouse applies a
 * table's skip indexes one after another, each to the granules the ones
 * before it kept, so the old filter, the smaller of the two, still rules
 * out most granules for one id at the cost it always had, and the new one
 * is read only for the granules it let through. Dropping it would also
 * leave every part the background build has not reached yet with no index
 * on sessionId at all: a read of one session would search all of its
 * project's headers until then.
 *
 * Cluster-aware (`runsInClusterMode` left at true): the analytics schema is
 * always a cluster, and a migration that opted out would be baselined and
 * never reach an existing install. Both statements target the local storage
 * table, ON CLUSTER, so every shard indexes its own rows.
 *
 * Safe to run again: the definition is added only if missing, and a second
 * MATERIALIZE INDEX reads nothing.
 */
export default class TightenRumSessionIdBloomFilter extends DataMigrationBase {
  public constructor() {
    super("TightenRumSessionIdBloomFilter");
  }

  // The model's sessionId column, which declares the index.
  public static getIndexedColumn(
    model: AnalyticsBaseModel,
  ): AnalyticsTableColumn | undefined {
    return model.tableColumns.find((column: AnalyticsTableColumn): boolean => {
      return column.skipIndex?.name === RUM_SESSION_ID_INDEX_NAME;
    });
  }

  public static getAddIndexStatement(
    model: AnalyticsBaseModel,
    column: AnalyticsTableColumn,
  ): string {
    return `ALTER TABLE ${getStorageTableName(model.tableName)}${onClusterClause()} ADD INDEX IF NOT EXISTS ${StatementGenerator.toSkipIndexDefinition(column)}`;
  }

  public static getMaterializeStatement(model: AnalyticsBaseModel): string {
    return `ALTER TABLE ${getStorageTableName(model.tableName)}${onClusterClause()} MATERIALIZE INDEX ${RUM_SESSION_ID_INDEX_NAME}`;
  }

  public override async migrate(): Promise<void> {
    const model: RumSession = new RumSession();
    const storageTable: string = getStorageTableName(model.tableName);
    const column: AnalyticsTableColumn | undefined =
      TightenRumSessionIdBloomFilter.getIndexedColumn(model);

    if (!column) {
      // The model declares it (a test holds it to it); if it ever stops, there is nothing to build.
      logger.warn(
        `TightenRumSessionIdBloomFilter: ${model.tableName} does not declare ${RUM_SESSION_ID_INDEX_NAME}; skipping.`,
      );
      return;
    }

    /*
     * Boot and the migrate Job both create the analytics tables before data
     * migrations run, from a model that already declares the index, so a
     * table that does not exist has nothing to build.
     */
    if (!(await ClickHouseMigrationUtil.tableExists(storageTable))) {
      logger.info(
        `TightenRumSessionIdBloomFilter: ${storageTable} does not exist; nothing to build.`,
      );
      return;
    }

    try {
      await MetricService.execute(
        TightenRumSessionIdBloomFilter.getAddIndexStatement(model, column),
        MigrationExecuteOptions,
      );

      await MetricService.execute(
        TightenRumSessionIdBloomFilter.getMaterializeStatement(model),
        MaterializeInBackgroundOptions,
      );
    } catch (err) {
      logger.error(
        `TightenRumSessionIdBloomFilter: failed on ${storageTable}:`,
      );
      logger.error(err as Error);

      /*
       * Failing rather than being recorded as done with the older rows left
       * without the index: the runner halts the chain here and the next run
       * retries it, and a table already queued is queued again at no cost.
       */
      throw new Error(
        `TightenRumSessionIdBloomFilter: could not build ${RUM_SESSION_ID_INDEX_NAME} on ${storageTable}: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
    }

    logger.info(
      `TightenRumSessionIdBloomFilter: queued the build of ${RUM_SESSION_ID_INDEX_NAME} on ${storageTable}; it runs in the background (system.mutations).`,
    );
  }

  public override async rollback(): Promise<void> {
    /*
     * Deliberately a no-op. idx_session_id is still there on an install
     * this ran on, and dropping the new index would only bring back the
     * reads it rules granules out of; a re-run of migrate() is idempotent.
     */
    return;
  }
}
