import { AppVersion } from "../../EnvironmentConfig";
import MigrationWaitStatus, {
  MigrationWait,
  MigrationWaitPhase,
} from "../../Utils/Database/MigrationWaitStatus";
import logger, { OPERATOR_NOTICE } from "../../Utils/Logger";
import {
  MIGRATION_RUN_STOPPED_AFTER_MS,
  MigrationRunPhase,
  MigrationRunRunner,
  MigrationRunStatus,
} from "../../../Types/Database/MigrationRun";
import Sleep from "../../../Types/Sleep";
import { SchemaMigrationWaitPolicy } from "./SchemaMigrationWait";
import { DataSource } from "typeorm";

/*
 * Keeps a process that does not sync ClickHouse's schema itself from
 * starting before its release's migrate Job has synced it (#12891).
 *
 * WHY
 *
 * The migrate Job syncs ClickHouse's tables and views right after the
 * Postgres schema migrations, which the new pods of a release wait for
 * (SchemaMigrationWait). They did not wait for this sync, so a release that
 * adds a ClickHouse table or column served errors - an insert into a table
 * not there yet - until the Job caught up.
 *
 * HOW
 *
 * PostgresDatabase.connect() calls this right after SchemaMigrationWait.
 * The Job's run of the migrations is in MigrationRun (MigrationRunRecorder,
 * #12883), and it moves on from the ClickHouse step to the data migrations
 * only once the sync is through. So while a run of this release's migrate
 * Job is running - its heartbeat less than two minutes old - and none of
 * its runs has passed that step, this reads again every five seconds. A
 * process waits only on evidence that a Job of its release is under way:
 * with no such run - no migrate Job (Docker Compose, where the app syncs as
 * it starts), a run that failed or stopped reporting, runs deleted after 30
 * days, a release before MigrationRun - it starts as it did. While it
 * waits, its /status/ready says so (MigrationWaitStatus, BootStatus; #13078).
 *
 * BOUNDED, AND NEVER FATAL
 *
 * It waits within what is left of DATABASE_MIGRATION_WAIT_TIMEOUT_MS after
 * the schema wait, so both fit in the chart's startup probe window, and
 * then starts anyway, saying so: the Postgres schema is there, and a sync
 * that failed or stopped is OneUptime Health's to report, not a reason to
 * keep the release from starting. A read that fails starts it too.
 */

const RUNS_OF_RELEASE_QUERY: string = `SELECT
  count(*) FILTER (
    WHERE "status" = '${MigrationRunStatus.Running}'
      AND "heartbeatAt" > now() - interval '${Math.round(
        MIGRATION_RUN_STOPPED_AFTER_MS / 1000,
      )} seconds'
  )::int AS "running",
  count(*) FILTER (
    WHERE "status" = '${MigrationRunStatus.Done}'
       OR "phase" IN ('${MigrationRunPhase.DataMigration}', '${MigrationRunPhase.StartupMigration}')
  )::int AS "synced"
  FROM "MigrationRun"
 WHERE "appVersion" = $1 AND "runner" = '${MigrationRunRunner.MigrateJob}'`;

const FIND_TABLE: string = `SELECT to_regclass('"MigrationRun"') IS NOT NULL AS "exists"`;

export enum ClickhouseSchemaSyncState {
  // A run of this release has passed the ClickHouse step.
  Synced = "Synced",
  // A run of this release is running, and none has passed it yet.
  Pending = "Pending",
  // Nothing says a Job of this release syncs it.
  Unknown = "Unknown",
}

export default class ClickhouseSchemaSyncWait {
  /*
   * Returns once this release's ClickHouse schema is synced, when nothing
   * says a Job syncs it, or when `policy.timeoutInMs` is spent; never
   * throws.
   */
  public static async waitForSync(
    dataSource: DataSource,
    policy: SchemaMigrationWaitPolicy,
    appVersion: string = AppVersion,
  ): Promise<void> {
    const startedAt: number = Date.now();
    let loggedAt: number | null = null;

    // What /status/ready says while this waits (BootStatus, #13078).
    const status: MigrationWait = {
      phase: MigrationWaitPhase.ClickhouseSchema,
      appVersion: appVersion,
      since: new Date(startedAt),
    };

    try {
      for (;;) {
        let state: ClickhouseSchemaSyncState;

        try {
          state = await this.getSyncState(dataSource, appVersion);
        } catch (error) {
          logger.warn(
            `Could not read whether the migrate Job has synced ClickHouse's schema for ${appVersion}: ${
              error instanceof Error ? error.message : String(error)
            }. Starting without waiting for it.`,
            OPERATOR_NOTICE,
          );
          return;
        }

        const waitedInMs: number = Date.now() - startedAt;

        if (state !== ClickhouseSchemaSyncState.Pending) {
          if (loggedAt !== null) {
            logger.info(
              `The migrate Job synced ClickHouse's schema for ${appVersion}, after ${Math.round(
                waitedInMs / 1000,
              )} s of waiting; continuing to start.`,
              OPERATOR_NOTICE,
            );
          }
          return;
        }

        const remainingInMs: number = policy.timeoutInMs - waitedInMs;

        if (remainingInMs <= 0) {
          logger.warn(
            `${
              policy.timeoutInMs > 0
                ? `Gave up after ${Math.round(waitedInMs / 1000)} s waiting for`
                : "Not waiting for"
            } the migrate Job to sync ClickHouse's schema for ${appVersion}: starting anyway. Until it is synced, what this release adds to ClickHouse - a table, a column - fails. OneUptime Health and the Migrations page say how the Job goes.`,
            OPERATOR_NOTICE,
          );
          return;
        }

        if (
          loggedAt === null ||
          Date.now() - loggedAt >= policy.logIntervalInMs
        ) {
          logger.info(
            loggedAt === null
              ? `The Postgres schema is up to date. Waiting for the migrate Job to sync ClickHouse's schema for ${appVersion}, which it does next, before starting: what this release adds to ClickHouse fails until then. Waiting at most ${Math.round(
                  remainingInMs / 1000,
                )} s more.`
              : `Still waiting, after ${Math.round(
                  waitedInMs / 1000,
                )} s, for the migrate Job to sync ClickHouse's schema for ${appVersion}.`,
            OPERATOR_NOTICE,
          );
          loggedAt = Date.now();
        }

        MigrationWaitStatus.set(status);

        await Sleep.sleep(Math.min(policy.pollIntervalInMs, remainingInMs));
      }
    } finally {
      MigrationWaitStatus.clear(status);
    }
  }

  // Whether the migrate Job of `appVersion` has synced ClickHouse's schema.
  public static async getSyncState(
    dataSource: DataSource,
    appVersion: string,
  ): Promise<ClickhouseSchemaSyncState> {
    const tables: unknown = await dataSource.query(FIND_TABLE);

    if (
      !Array.isArray(tables) ||
      !(tables[0] as { exists?: unknown } | undefined)?.exists
    ) {
      return ClickhouseSchemaSyncState.Unknown;
    }

    const rows: unknown = await dataSource.query(RUNS_OF_RELEASE_QUERY, [
      appVersion,
    ]);
    const row: { running?: unknown; synced?: unknown } =
      (Array.isArray(rows) ? rows[0] : null) || {};

    if (Number(row.synced) > 0) {
      return ClickhouseSchemaSyncState.Synced;
    }

    return Number(row.running) > 0
      ? ClickhouseSchemaSyncState.Pending
      : ClickhouseSchemaSyncState.Unknown;
  }
}
