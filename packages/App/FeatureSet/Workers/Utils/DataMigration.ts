import DataMigrations from "../DataMigrations/Index";
import OneUptimeDate from "Common/Types/Date";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import DataMigrationService from "Common/Server/Services/DataMigrationService";
import {
  MigrationFailureType,
  recordMigrationFailure,
} from "Common/Server/Utils/Database/MigrationFailureLog";
import MigrationProgressLog, {
  boundedLockWaitDescriber,
  MigrationKind,
} from "Common/Server/Utils/Database/MigrationProgressLog";
import MigrationRunRecorder, {
  MigrationRunStep,
} from "Common/Server/Utils/Database/MigrationRunRecorder";
import { MigrationRunPhase } from "Common/Types/Database/MigrationRun";
import { PostgresLockTimeoutMs } from "Common/Server/EnvironmentConfig";
import { withPostgresAdvisoryLock } from "Common/Server/Utils/Database/PostgresAdvisoryLock";
import MigratedVersion from "Common/Server/Utils/Database/MigratedVersion";
import logger from "Common/Server/Utils/Logger";
import DataMigration from "Common/Models/DatabaseModels/DataMigration";
import { LIMIT_INFINITY } from "Common/Types/Database/LimitMax";
import DataMigrationBase from "../DataMigrations/DataMigrationBase";
import { recordMigratedBy } from "./MigratedByRecord";
import PostgresDatabase, {
  DatabaseSource,
} from "Common/Server/Infrastructure/PostgresDatabase";

/*
 * Deterministic 64-bit Postgres session advisory lock ID
 * (`0x6f6e64e2_94998001`: pg_locks lists it with classid 1869505762 and
 * objid 2493087745) that serializes data migrations across concurrent pod
 * boots (Docker Compose app + worker, or Helm deploys with
 * `migrate.enabled=false`). Distinct from STARTUP_MIGRATION_ADVISORY_LOCK_ID
 * and SCHEMA_MIGRATION_ADVISORY_LOCK_ID (...002 and ...003) so the three
 * never block each other.
 */
export const DATA_MIGRATION_ADVISORY_LOCK_ID: string = "8029466109966647297";

/*
 * The names of the data migrations that ran (#12164): one read, where a boot
 * asked about each migration in turn under the lock - one round trip per
 * migration, 248 in all when this was written - to learn that none was
 * pending.
 */
export async function getExecutedDataMigrationNames(): Promise<Set<string>> {
  const executed: Array<DataMigration> = await DataMigrationService.findBy({
    query: {
      executed: true,
    },
    select: {
      name: true,
    },
    limit: LIMIT_INFINITY,
    skip: 0,
    props: {
      isRoot: true,
    },
  });

  return new Set<string>(
    executed
      .map((migration: DataMigration): string => {
        return migration.name || "";
      })
      .filter((name: string): boolean => {
        return name.length > 0;
      }),
  );
}

const RunDatabaseMigrations: PromiseVoidFunction = async (): Promise<void> => {
  const dataSource: DatabaseSource | null = PostgresDatabase.getDataSource();

  if (!dataSource) {
    logger.error(
      "Skipping data migrations: Postgres DataSource is not connected.",
    );
    return;
  }

  /*
   * What has not run yet, from one read (#12164). Nearly every boot finds
   * nothing: it then takes no lock and holds no connection for one. Should
   * the read fail, every migration is asked about in turn, as before.
   */
  let executedNames: Set<string> | null = null;

  try {
    executedNames = await getExecutedDataMigrationNames();
  } catch (err) {
    logger.error(
      "Could not read which data migrations have run; asking about each in turn.",
      { service: "workers" },
    );
    logger.error(err, { service: "workers" });
  }

  /*
   * Which version ran the migrations here, once per version (#12775): what
   * the Health page names after a rollback. Never throws.
   */
  await recordMigratedBy({ executedNames: executedNames });

  const pendingMigrations: Array<DataMigrationBase> = DataMigrations.filter(
    (migration: DataMigrationBase): boolean => {
      return !executedNames || !executedNames.has(migration.name);
    },
  );

  if (pendingMigrations.length === 0) {
    logger.debug("No data migration is pending.", { service: "workers" });
    // This version's migrations are complete: the next upgrade is checked from it (#12864).
    await MigratedVersion.record(dataSource);
    return;
  }

  /*
   * Serialize the entire data-migration loop across processes, under a lock
   * on a connection of its own, so concurrent boots under Docker Compose or
   * `migrate.enabled=false` never race on the same migration or insert
   * duplicate `DataMigrations` rows. That connection is set never to end for
   * being idle, however long the migrations run, and a process that waits
   * tries the lock once a second rather than waiting in Postgres, which
   * logged an error every lock_timeout (withPostgresAdvisoryLock, #13032).
   * The lock is always given up and its connection closed before any
   * failure is re-thrown.
   */
  let firstFailure: { name: string; error: unknown } | null = null;

  /*
   * Each migration says when it starts, every 30 seconds while it runs
   * longer, and when it is done, at every LOG_LEVEL but OFF (#12884).
   */
  const progress: MigrationProgressLog = new MigrationProgressLog({
    kind: MigrationKind.Data,
    total: pendingMigrations.length,
    describeWait: boundedLockWaitDescriber(PostgresLockTimeoutMs),
  });

  /*
   * And in the run's row, for every build to read: in the migrate Job its
   * run goes on, and a boot that migrates writes a run of its own (#12883).
   */
  const step: MigrationRunStep = MigrationRunRecorder.beginStep({
    phase: MigrationRunPhase.DataMigration,
    dataSource: dataSource,
  });

  await withPostgresAdvisoryLock(
    dataSource,
    {
      lockId: DATA_MIGRATION_ADVISORY_LOCK_ID,
      lock: "the data migration lock",
      work: "the data migrations",
    },
    async (): Promise<void> => {
      for (const migration of pendingMigrations) {
        try {
          /*
           * Asked again under the lock: another process may have run it
           * while this one waited for the lock.
           */
          const existingMigration: DataMigration | null =
            await DataMigrationService.findOneBy({
              query: {
                name: migration.name,
                executed: true,
              },
              props: {
                isRoot: true,
              },
            });

          if (existingMigration) {
            logger.debug("Skipping Database Migration:" + migration.name, {
              service: "workers",
            });
            continue;
          }

          /*
           * Baseline legacy ClickHouse schema migrations: the analytics schema is
           * always a cluster (Distributed over local ReplicatedMergeTree) and the
           * boot schema-sync already builds it, so running these historical
           * single-node DDL migrations against the Distributed / *Local tables
           * would fail and halt the chain. Record them as executed without running
           * them; the ConvertAnalyticsTablesToCluster migration handles any
           * existing data.
           */
          if (!migration.runsInClusterMode()) {
            logger.info(
              "Baselining Database Migration on clustered ClickHouse (recorded without running): " +
                migration.name,
            );
            const baselined: DataMigration = new DataMigration();
            baselined.name = migration.name;
            baselined.executed = true;
            baselined.executedAt = OneUptimeDate.getCurrentDate();
            await DataMigrationService.create({
              data: baselined,
              props: {
                isRoot: true,
              },
            });
            continue;
          }

          progress.started({
            name: migration.name,
            index: pendingMigrations.indexOf(migration) + 1,
          });
          MigrationRunRecorder.migrationStarted({
            name: migration.name,
            index: pendingMigrations.indexOf(migration) + 1,
            total: pendingMigrations.length,
          });

          await migration.migrate();

          // add it to the database.
          const dataMigration: DataMigration = new DataMigration();
          dataMigration.name = migration.name;
          dataMigration.executed = true;
          dataMigration.executedAt = OneUptimeDate.getCurrentDate();

          await DataMigrationService.create({
            data: dataMigration,
            props: {
              isRoot: true,
            },
          });

          progress.finished(migration.name);
        } catch (err) {
          progress.stop();

          logger.error("Database Migration Failed:" + migration.name, {
            service: "workers",
          });
          logger.error(err, { service: "workers" });

          /*
           * Persist the failure so the admin health page can explain why this
           * (and every migration after it) is pending. Best-effort — the helper
           * never throws — so it can't stop us from halting the chain below.
           */
          await recordMigrationFailure(dataSource, {
            migrationName: migration.name,
            migrationType: MigrationFailureType.DataMigration,
            error: err,
          });
          await MigrationRunRecorder.fail(err);

          logger.debug("Rolling back Database Migration:" + migration.name, {
            service: "workers",
          });

          try {
            await migration.rollback();
          } catch (rollbackErr) {
            logger.error(
              "Database Migration Rollback Failed:" + migration.name,
              {
                service: "workers",
              },
            );
            logger.error(rollbackErr, { service: "workers" });
          }

          firstFailure = { name: migration.name, error: err };
          break; // Stop running migrations
        }
      }
    },
  ).catch(async (err: unknown): Promise<never> => {
    // The lock, or the connection holding it, failed: the run says so.
    await MigrationRunRecorder.fail(err);
    throw err;
  });

  /*
   * Propagate the failure now the chain has halted and the advisory lock has
   * been released. The migrate Job's .catch() turns this into process.exit(1),
   * failing the Helm Job/hook so the deploy surfaces the broken migration
   * instead of silently shipping a schema that is frozen at this migration. On
   * runtime pods the on-boot call is fire-and-forget with its own .catch
   * (Workers/Index.ts), so this only logs there and never crashes the pod.
   */
  if (firstFailure) {
    const failure: { name: string; error: unknown } = firstFailure;
    const underlying: Error =
      failure.error instanceof Error
        ? failure.error
        : new Error(String(failure.error));

    throw new Error(
      `Data migration "${failure.name}" failed; halting the migration chain (every migration after it is skipped until this one succeeds). Underlying error: ${underlying.message}`,
    );
  }

  await MigratedVersion.record(dataSource);

  // The step is done once the version is recorded, which never throws.
  await MigrationRunRecorder.endStep(step);
};

export default RunDatabaseMigrations;
