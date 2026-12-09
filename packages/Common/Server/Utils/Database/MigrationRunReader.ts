import { DataSource } from "typeorm";
import MigrationRunUtil, {
  MigrationRunSnapshot,
} from "../../../Types/Database/MigrationRun";

/*
 * THE LATEST RUNS OF THE MIGRATIONS, AS EVERY BUILD READS THEM (#12883).
 *
 * MigrationRunRecorder keeps a row of MigrationRun up to date while a run
 * goes. OneUptime Health and the Migrations page read the latest ones with
 * this one plain query, on the "startedAt" index: during an upgrade they are
 * answered by the old release, so the query names only columns that are
 * never renamed, and the database's clock (`readAt`) measures how long a run
 * has gone, and how long since it said so.
 */

// Enough to find the latest run of a newer release behind a few of this one's.
export const LATEST_MIGRATION_RUNS_READ: number = 20;

export const LATEST_MIGRATION_RUNS_QUERY: string = `SELECT "appVersion", "runner", "hostName", "status", "phase",
       "migrationName", "migrationIndex", "migrationTotal", "errorMessage",
       "startedAt", "heartbeatAt", "migrationStartedAt", "finishedAt",
       now() AS "readAt"
  FROM "MigrationRun"
 ORDER BY "startedAt" DESC
 LIMIT ${LATEST_MIGRATION_RUNS_READ}`;

export default class MigrationRunReader {
  /*
   * The latest runs, newest first. Null when they cannot be read: before
   * MigrationRun exists, or when the read fails. Never throws.
   */
  public static async readLatest(
    dataSource: DataSource | null | undefined,
  ): Promise<Array<MigrationRunSnapshot> | null> {
    if (!dataSource || !dataSource.isInitialized) {
      return null;
    }

    try {
      return MigrationRunUtil.readAll(
        await dataSource.query(LATEST_MIGRATION_RUNS_QUERY),
      );
    } catch {
      return null;
    }
  }
}
