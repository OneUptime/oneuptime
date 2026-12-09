import StartupMigrations from "../StartupMigrations/Index";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import { withPostgresAdvisoryLock } from "Common/Server/Utils/Database/PostgresAdvisoryLock";
import MigrationProgressLog, {
  boundedLockWaitDescriber,
  MigrationKind,
} from "Common/Server/Utils/Database/MigrationProgressLog";
import { PostgresLockTimeoutMs } from "Common/Server/EnvironmentConfig";
import logger from "Common/Server/Utils/Logger";
import {
  clearMigrationFailures,
  MigrationFailureType,
  recordMigrationFailure,
} from "Common/Server/Utils/Database/MigrationFailureLog";
import PostgresDatabase, {
  DatabaseSource,
} from "Common/Server/Infrastructure/PostgresDatabase";

/*
 * Deterministic 64-bit Postgres session advisory lock ID
 * (`0x6f6e64e2_94998002`: pg_locks lists it with classid 1869505762 and
 * objid 2493087746) that serializes startup migrations across concurrent
 * worker boots. Distinct from DATA_MIGRATION_ADVISORY_LOCK_ID and
 * SCHEMA_MIGRATION_ADVISORY_LOCK_ID (...001 and ...003) so the three never
 * contend on the same lock.
 */
export const STARTUP_MIGRATION_ADVISORY_LOCK_ID: string = "8029466109966647298";

const STARTUP_MIGRATION_LOCK_TIMEOUT_MS: number = 2 * 60 * 1000;

const RunStartupMigrations: PromiseVoidFunction = async (): Promise<void> => {
  /*
   * Startup migrations write to Postgres. Bail out cleanly when it is not
   * connected rather than letting every migration in the list fail one by one
   * and bury the actual cause under N stack traces.
   */
  const dataSource: DatabaseSource | null = PostgresDatabase.getDataSource();

  if (!dataSource) {
    logger.error(
      "Skipping startup migrations: Postgres DataSource is not connected.",
    );
    return;
  }

  /*
   * Each migration says when it starts, every 30 seconds while it runs
   * longer, and when it is done, at every LOG_LEVEL but OFF (#12884).
   */
  const progress: MigrationProgressLog = new MigrationProgressLog({
    kind: MigrationKind.Startup,
    total: StartupMigrations.length,
    describeWait: boundedLockWaitDescriber(PostgresLockTimeoutMs),
  });

  try {
    await withPostgresAdvisoryLock(
      dataSource,
      {
        lockId: STARTUP_MIGRATION_ADVISORY_LOCK_ID,
        lock: "the startup migration lock",
        work: "the startup migrations",
        acquireTimeoutMs: STARTUP_MIGRATION_LOCK_TIMEOUT_MS,
      },
      async (): Promise<void> => {
        for (const migration of StartupMigrations) {
          try {
            await progress.track(
              {
                name: migration.name,
                index: StartupMigrations.indexOf(migration) + 1,
              },
              (): Promise<void> => {
                return migration.migrate();
              },
            );

            // It ran: a failure an earlier start recorded is over (#12891).
            await clearMigrationFailures(dataSource, {
              migrationName: migration.name,
              migrationType: MigrationFailureType.StartupMigration,
            });
          } catch (err) {
            /*
             * Startup migrations sync env-driven state; a failure must never
             * crash the pod or block boot, so log and continue with the next one.
             */
            logger.error("Startup Migration Failed: " + migration.name, {
              service: "workers",
            });
            logger.error(err, { service: "workers" });

            /*
             * And kept, until a later start runs it, for the Migrations page
             * and OneUptime Health: what it applies did not apply (#12891).
             */
            await recordMigrationFailure(dataSource, {
              migrationName: migration.name,
              migrationType: MigrationFailureType.StartupMigration,
              error: err,
            });
          }
        }
      },
    );
  } catch (err) {
    /*
     * Startup migrations are non-fatal by design: if the advisory lock cannot
     * be acquired (e.g. timeout or transient disconnect), log clearly and
     * allow boot to proceed rather than crashing the pod.
     */
    logger.error(
      "Failed to acquire Postgres advisory lock for startup migrations:",
      { service: "workers" },
    );
    logger.error(err, { service: "workers" });
  }
};

export default RunStartupMigrations;
