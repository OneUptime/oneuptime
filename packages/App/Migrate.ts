import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import Redis from "Common/Server/Infrastructure/Redis";
import InstanceEncryptionKeyCheckService from "Common/Server/Services/InstanceEncryptionKeyCheckService";
import {
  ClickhouseAppInstance,
  ClickhouseIngestInstance,
  ClickhouseMigrationInstance,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import RunDatabaseMigrations from "./FeatureSet/Workers/Utils/DataMigration";
import RunStartupMigrations from "./FeatureSet/Workers/Utils/StartupMigration";
import AnalyticsTableManagement from "./FeatureSet/Workers/Utils/AnalyticsDatabase/TableManegement";
import ClickhouseSchemaSync from "./FeatureSet/Workers/Utils/AnalyticsDatabase/ClickhouseSchemaSync";
import logger from "Common/Server/Utils/Logger";
import MigratedVersion, {
  MajorVersionRefusal,
} from "Common/Server/Utils/Database/MigratedVersion";
import MigrationRunRecorder from "Common/Server/Utils/Database/MigrationRunRecorder";
import Telemetry from "Common/Server/Utils/Telemetry";
import { MigrationRunPhase } from "Common/Types/Database/MigrationRun";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";

/*
 * One-shot migration runner. Runs the SAME schema + data migrations the app
 * normally runs on boot, but as a single dedicated process (a Helm
 * pre-upgrade / post-install Job) instead of on every replica. This is what
 * lets the runtime pods be gated off (RUN_DATABASE_MIGRATIONS_ON_BOOT=false),
 * which keeps boot DDL off the pooled runtime connections. Runners that do
 * start together take turns: the schema step, the startup migrations and the
 * data migrations each hold a Postgres advisory lock (see
 * Common/Server/Infrastructure/Postgres/SchemaMigrationRunnerLock.ts and
 * Workers/Utils/DataMigration.ts). The schema step's is taken only while it
 * applies migrations, and given up before the data migrations.
 *
 * Connect to the backend DIRECTLY (the chart points this Job at the real
 * database, bypassing PgBouncer) so migrations never depend on the pooler.
 */

const APP_NAME: string = "migrate";

const migrate: PromiseVoidFunction = async (): Promise<void> => {
  Telemetry.init({
    serviceName: APP_NAME,
  });

  /*
   * One run in MigrationRun for every step below, kept up to date while it
   * goes, with a heartbeat (#12883): while the new release's pods wait for
   * this Job, the old release's pods answer OneUptime Health, and read
   * there which migration it is on, or why it stopped. It begins before the
   * check of the major version, whose refusal is a run that failed too.
   */
  MigrationRunRecorder.beginJob();

  /*
   * One major version at a time (#12864): refuse an upgrade that skips one
   * from the version this database is migrated to, before anything is
   * migrated, unless ONEUPTIME_ALLOW_MAJOR_SKIP (migrate.allowMajorSkip) is
   * set. The old pods keep running meanwhile; the new ones wait for the
   * schema migrations this refuses. On Docker Compose, npm run upgrade runs
   * this in a one-off app container, and hands it ONEUPTIME_ALLOW_MAJOR_SKIP
   * from its own environment (Scripts/Install/Upgrade.js, #13238). The
   * refusal is written as the run's failure, through a connection of the
   * check's own: OneUptime Health says it after the Job and its log are
   * gone, and the major versions to take in turn (#13116).
   */
  await MigratedVersion.refuseMajorVersionSkip({
    options: PostgresAppInstance.getDatasourceOptions(),
    onRefused: (refusal: MajorVersionRefusal): Promise<void> => {
      return MigrationRunRecorder.refuseUpgrade(refusal);
    },
  });

  logger.debug(
    `${APP_NAME}: connecting to Postgres (applies schema migrations)`,
  );
  /*
   * connect() applies every pending TypeORM schema migration:
   * RUN_DATABASE_MIGRATIONS_ON_BOOT is left unset (true) for this process.
   * It does so through SchemaMigrationRunner, on a connection of their own:
   * a statement waits at most DATABASE_MIGRATION_LOCK_TIMEOUT_MS for a lock,
   * and a migration that runs out is rolled back and retried, so a busy table
   * delays the migration instead of the migration blocking the table.
   */
  await PostgresAppInstance.connect();

  // The pool the schema step wrote the run through, for the steps after it.
  MigrationRunRecorder.useDataSource(PostgresAppInstance.getDataSource());

  /*
   * Before a data migration reads or writes a stored credential: whether
   * ENCRYPTION_SECRET is the key this database was encrypted with (#12874).
   * A key check it does not read stops the Job here, with a line naming
   * ENCRYPTION_SECRET, unless ALLOW_ENCRYPTION_SECRET_MISMATCH=true: what
   * the migrations would encrypt with the wrong key would leave the database
   * under two keys once the right one is back.
   */
  await InstanceEncryptionKeyCheckService.checkAtBoot();

  /*
   * Data migrations write through the Service layer, which emits realtime
   * events (Redis) and reads/writes ClickHouse — connect the same datastores a
   * normal app boot would, so migrations behave identically.
   */
  await Redis.connect();
  await ClickhouseAppInstance.connect(
    ClickhouseAppInstance.getDatasourceOptions(),
  );
  await ClickhouseIngestInstance.connect(
    ClickhouseIngestInstance.getDatasourceOptions(),
  );
  /*
   * Migration pool (higher socket-idle timeout) — the schema sync and data
   * migrations below route through this so long DDL/mutations are not
   * destroyed at the App pool's 58s idle timeout.
   */
  await ClickhouseMigrationInstance.connect(
    ClickhouseMigrationInstance.getDatasourceOptions(),
  );

  /*
   * Ensure the ClickHouse analytics tables + materialized views exist BEFORE
   * running data migrations — mirrors the worker boot order (Workers/Index.ts).
   * Several data migrations ALTER ClickHouse tables and would throw
   * UNKNOWN_TABLE on a fresh ClickHouse if the tables aren't created first.
   * Both are idempotent (CREATE ... IF NOT EXISTS), so this is safe on upgrades.
   */
  logger.debug(`${APP_NAME}: ensuring ClickHouse tables + materialized views`);
  MigrationRunRecorder.enterPhase(MigrationRunPhase.ClickhouseSchema);
  // With what it could not do, kept for the Migrations page (#12891).
  await ClickhouseSchemaSync.run();

  logger.debug(`${APP_NAME}: running data migrations`);
  MigrationRunRecorder.enterPhase(MigrationRunPhase.DataMigration);
  await RunDatabaseMigrations();

  /*
   * ON CLUSTER DDL above is confirmed best-effort (null_status_on_timeout):
   * a slow host degrades to background execution instead of failing the run.
   * Loudly report anything still unfinished so a wedged DDL queue can't hide
   * behind a green Job. Advisory only — never fails the migration.
   */
  await AnalyticsTableManagement.warnOnUnfinishedDistributedDdl();

  /*
   * Startup migrations (run on every boot AND on every migrate Job) sync
   * env-driven state such as the GLOBAL_LLM_PROVIDER_* seeded provider, so a
   * deploy applies the desired state even before app pods restart. They are
   * non-fatal by design (runtime pods only log failures), so never fail the
   * migrate Job / deploy over them either.
   */
  logger.debug(`${APP_NAME}: running startup migrations`);
  MigrationRunRecorder.enterPhase(MigrationRunPhase.StartupMigration);
  try {
    await RunStartupMigrations();
  } catch (err) {
    logger.error(`${APP_NAME}: startup migrations failed (non-fatal):`);
    logger.error(err);
  }

  logger.debug(`${APP_NAME}: migrations complete`);
  await MigrationRunRecorder.finishJob();
};

migrate()
  .then(async () => {
    await Telemetry.shutdown();
    return process.exit(0);
  })
  .catch(async (err: Error) => {
    logger.error("Migrate failed:");
    logger.error(err);
    // The run's row says why, after the Job and its log are gone (#12883).
    await MigrationRunRecorder.fail(err);
    await Telemetry.shutdown();
    return process.exit(1);
  });
