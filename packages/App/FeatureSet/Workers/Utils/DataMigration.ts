import DataMigrations from "../DataMigrations/Index";
import OneUptimeDate from "Common/Types/Date";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import DataMigrationService from "Common/Server/Services/DataMigrationService";
import {
  MigrationFailureType,
  recordMigrationFailure,
} from "Common/Server/Utils/Database/MigrationFailureLog";
import { withPostgresAdvisoryLock } from "Common/Server/Utils/Database/PostgresAdvisoryLock";
import logger from "Common/Server/Utils/Logger";
import DataMigration from "Common/Models/DatabaseModels/DataMigration";
import PostgresDatabase, {
  DatabaseSource,
} from "Common/Server/Infrastructure/PostgresDatabase";

/*
 * Deterministic 64-bit Postgres session advisory lock ID (`0x6f6e657500000001`,
 * "oneu" namespace + runner #1) that serializes data migrations across
 * concurrent pod boots (Docker Compose app + worker, or Helm deploys with
 * `migrate.enabled=false`). Distinct from STARTUP_MIGRATION_ADVISORY_LOCK_ID
 * so data migrations and startup migrations never block each other.
 */
export const DATA_MIGRATION_ADVISORY_LOCK_ID: string = "8029466109966647297";

const DATA_MIGRATION_LOCK_NAME: string = "oneuptime:data-migration-runner";

const RunDatabaseMigrations: PromiseVoidFunction = async (): Promise<void> => {
  const dataSource: DatabaseSource | null = PostgresDatabase.getDataSource();

  if (!dataSource) {
    logger.error(
      "Skipping data migrations: Postgres DataSource is not connected.",
    );
    return;
  }

  /*
   * Serialize the entire data-migration loop across processes on a dedicated
   * pinned QueryRunner connection so concurrent boots under Docker Compose or
   * `migrate.enabled=false` never race on the same migration or insert
   * duplicate `DataMigrations` rows. The lock is always unlocked and the
   * connection released in `finally` before re-throwing any failure.
   */
  let firstFailure: { name: string; error: unknown } | null = null;

  await withPostgresAdvisoryLock(
    dataSource,
    {
      lockId: DATA_MIGRATION_ADVISORY_LOCK_ID,
      lockName: DATA_MIGRATION_LOCK_NAME,
    },
    async (): Promise<void> => {
      for (const migration of DataMigrations) {
        try {
          // check if this migration has already been run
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

          logger.debug("Running Database Migration:" + migration.name, {
            service: "workers",
          });

          await migration.migrate();

          logger.debug("Database Migration Complete:" + migration.name, {
            service: "workers",
          });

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
        } catch (err) {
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
  );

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
};

export default RunDatabaseMigrations;
