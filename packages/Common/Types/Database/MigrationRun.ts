/*
 * A RUN OF THE MIGRATIONS, AS EVERY BUILD READS IT (#12883).
 *
 * The migrate Job, or a process that migrates as it starts, keeps one row
 * of MigrationRun up to date while it applies a release's migrations: which
 * release, which step and which migration it is on, and a heartbeat every
 * 15 seconds (Server/Utils/Database/MigrationRunRecorder). The old release's
 * pods read the latest row during an upgrade, so OneUptime Health says how
 * far the new release's migrations are, and when they failed or stopped.
 *
 * The values are stored as written here: an older build reads them with one
 * plain query, so a value is never renamed.
 */

// What applies the migrations.
export enum MigrationRunRunner {
  // The Helm chart's migrate Job: every step, in one run.
  MigrateJob = "MigrateJob",
  // A process that migrates as it starts (Docker Compose's app): a run a step.
  AppBoot = "AppBoot",
}

export enum MigrationRunStatus {
  Running = "Running",
  Failed = "Failed",
  Done = "Done",
}

// The step a run is on, in the order the migrate Job takes them.
export enum MigrationRunPhase {
  /*
   * The migrate Job's check, before it migrates anything, that the upgrade
   * skips no major version from the one the database is migrated to
   * (Server/Utils/Database/MigratedVersion, #12864). A run that failed in
   * it was refused, and migrated nothing (#13116). Read as no step by a
   * build before it.
   */
  MajorVersionCheck = "MajorVersionCheck",
  /*
   * The backup an upgrade takes before its schema migrations, with the
   * Enterprise Edition's backups set up (#12908). Read as no step by a
   * build before it.
   */
  PreUpgradeBackup = "PreUpgradeBackup",
  PostgresSchema = "PostgresSchema",
  ClickhouseSchema = "ClickhouseSchema",
  DataMigration = "DataMigration",
  StartupMigration = "StartupMigration",
}

// How often a run that goes on says so.
export const MIGRATION_RUN_HEARTBEAT_INTERVAL_MS: number = 15 * 1000;

/*
 * A run still marked running whose last heartbeat is older than this has
 * stopped: its process was killed, or lost the database.
 */
export const MIGRATION_RUN_STOPPED_AFTER_MS: number = 2 * 60 * 1000;

/*
 * A run as OneUptime Health and the Migrations page read it: its times are
 * the database's (ISO), and so is `readAt`, when it was read, so how long
 * it has run, and how long it has been silent, never depend on the clock of
 * the pod that reads it.
 */
export interface MigrationRunSnapshot {
  // The release whose migrations it applies.
  appVersion: string;
  runner: MigrationRunRunner;
  hostName: string | null;
  status: MigrationRunStatus;
  phase: MigrationRunPhase | null;
  // The migration it is on, or failed at; null between two.
  migrationName: string | null;
  // Its place among the ones the step applies, from 1, and how many.
  migrationIndex: number | null;
  migrationTotal: number | null;
  errorMessage: string | null;
  startedAt: string;
  heartbeatAt: string;
  migrationStartedAt: string | null;
  finishedAt: string | null;
  readAt: string;
}

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const timeOf: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  const ms: number =
    value instanceof Date
      ? value.getTime()
      : typeof value === "string"
        ? Date.parse(value)
        : Number.NaN;

  return Number.isNaN(ms) ? null : new Date(ms).toISOString();
};

const textOf: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  return typeof value === "string" && value.trim() ? value.trim() : null;
};

const countOf: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  const count: number =
    typeof value === "number"
      ? value
      : typeof value === "string" && value.trim()
        ? Number(value)
        : Number.NaN;

  return Number.isInteger(count) && count >= 0 ? count : null;
};

const oneOf: <T extends string>(
  value: unknown,
  values: ReadonlyArray<T>,
) => T | null = <T extends string>(
  value: unknown,
  values: ReadonlyArray<T>,
): T | null => {
  return typeof value === "string" && values.includes(value as T)
    ? (value as T)
    : null;
};

export default class MigrationRunUtil {
  /*
   * A run as a row, or an answer, has it, read strictly: a row without its
   * release, status or times is none. Dates may be Date objects (a row) or
   * ISO text (an answer).
   */
  public static read(value: unknown): MigrationRunSnapshot | null {
    if (!isObject(value)) {
      return null;
    }

    const appVersion: string | null = textOf(value["appVersion"]);
    const runner: MigrationRunRunner | null = oneOf(
      value["runner"],
      Object.values(MigrationRunRunner),
    );
    const status: MigrationRunStatus | null = oneOf(
      value["status"],
      Object.values(MigrationRunStatus),
    );
    const startedAt: string | null = timeOf(value["startedAt"]);
    const heartbeatAt: string | null = timeOf(value["heartbeatAt"]);
    const readAt: string | null = timeOf(value["readAt"]);

    if (
      !appVersion ||
      !runner ||
      !status ||
      !startedAt ||
      !heartbeatAt ||
      !readAt
    ) {
      return null;
    }

    return {
      appVersion: appVersion,
      runner: runner,
      hostName: textOf(value["hostName"]),
      status: status,
      phase: oneOf(value["phase"], Object.values(MigrationRunPhase)),
      migrationName: textOf(value["migrationName"]),
      migrationIndex: countOf(value["migrationIndex"]),
      migrationTotal: countOf(value["migrationTotal"]),
      errorMessage: textOf(value["errorMessage"]),
      startedAt: startedAt,
      heartbeatAt: heartbeatAt,
      migrationStartedAt: timeOf(value["migrationStartedAt"]),
      finishedAt: timeOf(value["finishedAt"]),
      readAt: readAt,
    };
  }

  // Every run of a list that reads (see read), in its order.
  public static readAll(value: unknown): Array<MigrationRunSnapshot> {
    if (!Array.isArray(value)) {
      return [];
    }

    const runs: Array<MigrationRunSnapshot> = [];

    for (const row of value) {
      const run: MigrationRunSnapshot | null = MigrationRunUtil.read(row);

      if (run) {
        runs.push(run);
      }
    }

    return runs;
  }

  /*
   * A run still marked running whose heartbeat stopped more than
   * MIGRATION_RUN_STOPPED_AFTER_MS before it was read: its process was
   * killed, or lost the database, before it could say how it ended.
   */
  public static isStopped(run: MigrationRunSnapshot): boolean {
    return (
      run.status === MigrationRunStatus.Running &&
      MigrationRunUtil.getSilentForMs(run) > MIGRATION_RUN_STOPPED_AFTER_MS
    );
  }

  // How long before it was read the run last said it goes on.
  public static getSilentForMs(run: MigrationRunSnapshot): number {
    return Math.max(0, Date.parse(run.readAt) - Date.parse(run.heartbeatAt));
  }

  /*
   * How long what it is on has run, by the time it was read: the migration
   * it is on, or else the run. Once it has ended, until it ended.
   */
  public static getRunningForMs(run: MigrationRunSnapshot): number {
    const endMs: number = Date.parse(
      run.status === MigrationRunStatus.Running
        ? MigrationRunUtil.isStopped(run)
          ? run.heartbeatAt
          : run.readAt
        : run.finishedAt || run.heartbeatAt,
    );
    const startMs: number = Date.parse(
      run.migrationName && run.migrationStartedAt
        ? run.migrationStartedAt
        : run.startedAt,
    );

    return Math.max(0, endMs - startMs);
  }

  // How long the whole run has run, by the time it was read, or until it ended.
  public static getRunForMs(run: MigrationRunSnapshot): number {
    const endMs: number = Date.parse(
      run.status === MigrationRunStatus.Running
        ? MigrationRunUtil.isStopped(run)
          ? run.heartbeatAt
          : run.readAt
        : run.finishedAt || run.heartbeatAt,
    );

    return Math.max(0, endMs - Date.parse(run.startedAt));
  }
}
