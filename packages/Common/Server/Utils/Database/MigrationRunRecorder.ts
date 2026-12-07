import os from "os";
import { DataSource } from "typeorm";
import { AppVersion } from "../../EnvironmentConfig";
import logger from "../Logger";
import ObjectID from "../../../Types/ObjectID";
import {
  MIGRATION_RUN_HEARTBEAT_INTERVAL_MS,
  MigrationRunPhase,
  MigrationRunRunner,
  MigrationRunStatus,
} from "../../../Types/Database/MigrationRun";
import { scrubMigrationErrorText } from "./MigrationFailureLog";

/*
 * KEEPS THE ROW OF A RUN OF THE MIGRATIONS UP TO DATE (#12883).
 *
 * WHY
 *
 * During a Kubernetes upgrade the old release's pods serve while the new
 * release's migrate Job runs, so OneUptime Health is answered by the old
 * release, which knows nothing of the new release's migrations. A run's row
 * in MigrationRun says what the Job is doing, for every build to read: the
 * release, the step and the migration it is on, how far it is, and a
 * heartbeat every 15 seconds. A row still marked running whose heartbeat
 * stopped is a run whose process was killed.
 *
 * WHAT IS A RUN
 *
 * - The migrate Job (Migrate.ts, beginJob): one run for every step it takes,
 *   from the schema migrations to the startup migrations, Done once they are
 *   all through. A step tried again (connect() retries the schema step)
 *   carries on with it. An upgrade its check refuses, as it skips a major
 *   version, is a run that failed before them (refuseUpgrade, #13116).
 * - A process that migrates as it starts (Docker Compose's app): a run for
 *   each step that has migrations to apply - the schema migrations as it
 *   connects, the data migrations once it is up - begun and ended by the
 *   step. A boot with nothing to apply leaves no row, so restarting the old
 *   release never hides a newer release's run.
 *
 * HOW
 *
 * One row a run, written whole each time (INSERT ... ON CONFLICT), through
 * the app's pool: never on the migrations' own connection, whose
 * transaction would hide it until it commits and drop it with a rollback.
 * The times are the database's (now()), as every pod reads them. A
 * migration that starts is written within a second, a run that fails or
 * ends at once, and the heartbeat every 15 seconds.
 *
 * Every write is best-effort: it never fails or holds up a migration. Until
 * MigrationRun exists - its own migration is among the first a release that
 * has it applies - nothing is written, and whether it exists is looked up
 * again at most once a heartbeat.
 */

// The longest error kept of a run that failed.
const MAX_ERROR_MESSAGE_LENGTH: number = 10000;

// The columns' lengths (ColumnLength.ShortText, ColumnLength.LongText).
const MAX_SHORT_TEXT_LENGTH: number = 100;
const MAX_MIGRATION_NAME_LENGTH: number = 500;

// Runs older than this are deleted when a process writes its first run.
const RUNS_KEPT_FOR_DAYS: number = 30;

// A migration that starts is written this soon, with any that start after it.
const PROGRESS_WRITE_DELAY_MS: number = 1000;

const UPSERT_RUN: string = `INSERT INTO "MigrationRun"
  ("_id", "appVersion", "runner", "hostName", "status", "phase", "migrationName", "migrationIndex", "migrationTotal", "errorMessage",
   "startedAt", "heartbeatAt", "migrationStartedAt", "finishedAt", "version", "createdAt", "updatedAt")
VALUES ($1, $2, $3, $4, $5, $6, $7::varchar, $8, $9, $10,
  now(), now(),
  CASE WHEN $7::varchar IS NULL THEN NULL ELSE now() END,
  CASE WHEN $5::varchar = '${MigrationRunStatus.Running}' THEN NULL ELSE now() END,
  1, now(), now())
ON CONFLICT ("_id") DO UPDATE SET
  "status" = EXCLUDED."status",
  "phase" = EXCLUDED."phase",
  "migrationName" = EXCLUDED."migrationName",
  "migrationIndex" = EXCLUDED."migrationIndex",
  "migrationTotal" = EXCLUDED."migrationTotal",
  "errorMessage" = EXCLUDED."errorMessage",
  "heartbeatAt" = now(),
  "migrationStartedAt" = CASE
    WHEN EXCLUDED."migrationName" IS NULL THEN NULL
    WHEN "MigrationRun"."migrationName" IS NOT DISTINCT FROM EXCLUDED."migrationName" THEN "MigrationRun"."migrationStartedAt"
    ELSE now() END,
  "finishedAt" = CASE
    WHEN EXCLUDED."status" = '${MigrationRunStatus.Running}' THEN NULL
    ELSE COALESCE("MigrationRun"."finishedAt", now()) END,
  "updatedAt" = now()`;

const PRUNE_RUNS: string = `DELETE FROM "MigrationRun" WHERE "startedAt" < now() - interval '${RUNS_KEPT_FOR_DAYS} days'`;

const FIND_TABLE: string = `SELECT to_regclass('"MigrationRun"') IS NOT NULL AS "exists"`;

interface MigrationRunState {
  id: string;
  runner: MigrationRunRunner;
  status: MigrationRunStatus;
  phase: MigrationRunPhase | null;
  migrationName: string | null;
  migrationIndex: number | null;
  migrationTotal: number | null;
  errorMessage: string | null;
}

// A step of a run: whether it began the run, and so ends it.
export interface MigrationRunStep {
  ownsRun: boolean;
}

export interface MigrationRunRecorderOptions {
  heartbeatIntervalInMs?: number | undefined;
  progressWriteDelayInMs?: number | undefined;
  hostName?: string | undefined;
  appVersion?: string | undefined;
  now?: (() => number) | undefined;
}

const toText: (value: string | null, maxLength: number) => string | null = (
  value: string | null,
  maxLength: number,
): string | null => {
  return value ? value.substring(0, maxLength) : null;
};

/*
 * Why a run failed, as MigrationFailure keeps it: credentials redacted. Never
 * throws: a run's row never stands in the way of the error it records.
 */
const describeError: (error: unknown) => string | null = (
  error: unknown,
): string | null => {
  try {
    return scrubMigrationErrorText(
      error instanceof Error
        ? error.message || error.name || "Unknown error"
        : String(error),
    ).substring(0, MAX_ERROR_MESSAGE_LENGTH);
  } catch {
    return null;
  }
};

const toCount: (value: number | null | undefined) => number | null = (
  value: number | null | undefined,
): number | null => {
  return typeof value === "number" && Number.isInteger(value) && value >= 0
    ? value
    : null;
};

export class MigrationRunRecorder {
  private readonly heartbeatIntervalInMs: number;
  private readonly progressWriteDelayInMs: number;
  private readonly hostName: string;
  private readonly appVersion: string;
  private readonly now: () => number;

  private run: MigrationRunState | null = null;
  private dataSource: DataSource | null = null;
  private writing: Promise<void> = Promise.resolve();
  private heartbeat: ReturnType<typeof setInterval> | null = null;
  private progressWrite: ReturnType<typeof setTimeout> | null = null;
  // Whether MigrationRun exists, and when that was last looked up.
  private hasTable: boolean = false;
  private tableLookedUpAt: number | null = null;
  private hasPruned: boolean = false;
  private hasWarned: boolean = false;

  public constructor(options: MigrationRunRecorderOptions = {}) {
    this.heartbeatIntervalInMs =
      options.heartbeatIntervalInMs ?? MIGRATION_RUN_HEARTBEAT_INTERVAL_MS;
    this.progressWriteDelayInMs =
      options.progressWriteDelayInMs ?? PROGRESS_WRITE_DELAY_MS;
    this.hostName = options.hostName ?? os.hostname();
    this.appVersion = options.appVersion ?? AppVersion;
    this.now =
      options.now ||
      ((): number => {
        return Date.now();
      });
  }

  /*
   * The migrate Job, before it connects: one run for every step it takes.
   * Nothing is written until a step hands over a connection, or the check
   * of the major version refuses the upgrade (refuseUpgrade).
   */
  public beginJob(): void {
    this.run = this.newRun(MigrationRunRunner.MigrateJob, null);
  }

  /*
   * The app's pool, through which the run is written: the schema step hands
   * over the pool it is connecting, and a step after it the one connected.
   */
  public useDataSource(dataSource: DataSource | null | undefined): void {
    if (!dataSource || dataSource === this.dataSource) {
      return;
    }

    this.dataSource = dataSource;
    // Another pool, perhaps to a database restored meanwhile: look again.
    this.hasTable = false;
    this.tableLookedUpAt = null;
  }

  /*
   * A step with migrations to apply. In the migrate Job, the Job's run goes
   * on with it; elsewhere the step begins a run of its own, which it ends
   * (endStep).
   */
  public beginStep(data: {
    phase: MigrationRunPhase;
    dataSource?: DataSource | null | undefined;
  }): MigrationRunStep {
    this.useDataSource(data.dataSource);

    const run: MigrationRunState | null = this.run;

    if (
      run &&
      run.runner === MigrationRunRunner.MigrateJob &&
      run.status !== MigrationRunStatus.Done
    ) {
      // A step tried again carries on with the run it failed in.
      run.status = MigrationRunStatus.Running;
      run.errorMessage = null;
      this.enter(run, data.phase);
      return { ownsRun: false };
    }

    this.run = this.newRun(MigrationRunRunner.AppBoot, data.phase);
    this.keepBeating();
    this.writeSoon();
    return { ownsRun: true };
  }

  /*
   * The migrate Job goes on to a step that applies no counted migration of
   * its own here: ClickHouse's schema, the startup migrations. Nothing
   * outside the Job's run begins one.
   */
  public enterPhase(phase: MigrationRunPhase): void {
    const run: MigrationRunState | null = this.run;

    if (
      !run ||
      run.runner !== MigrationRunRunner.MigrateJob ||
      run.status !== MigrationRunStatus.Running
    ) {
      return;
    }

    this.enter(run, phase);
  }

  // A migration of the step starts: its name, and its place among the step's.
  public migrationStarted(data: {
    name: string;
    index: number | null;
    total: number | null;
  }): void {
    const run: MigrationRunState | null = this.run;

    if (!run || run.status !== MigrationRunStatus.Running) {
      return;
    }

    run.migrationName = toText(data.name, MAX_MIGRATION_NAME_LENGTH);
    run.migrationIndex = toCount(data.index);
    run.migrationTotal = toCount(data.total);
    this.writeSoon();
  }

  // The step's migrations are applied: a run the step began is done.
  public async endStep(step: MigrationRunStep): Promise<void> {
    const run: MigrationRunState | null = this.run;

    if (!run || run.status !== MigrationRunStatus.Running) {
      return;
    }

    // Between two steps the Job is on no migration.
    run.migrationName = null;
    run.migrationIndex = null;
    run.migrationTotal = null;

    if (!step.ownsRun) {
      this.writeSoon();
      return;
    }

    await this.end(run, MigrationRunStatus.Done, null);
  }

  /*
   * What the run is on failed, with the migration it is on. A run that
   * already failed keeps its first error: the Job's own catch says it
   * again.
   */
  public async fail(error: unknown): Promise<void> {
    const run: MigrationRunState | null = this.run;

    if (!run || run.status !== MigrationRunStatus.Running) {
      return;
    }

    await this.end(run, MigrationRunStatus.Failed, error);
  }

  /*
   * The migrate Job refused the upgrade before it migrated anything, as it
   * skips a major version (MigratedVersion, #12864). Its run is written as
   * failed in MajorVersionCheck, with the refusal as its error, through
   * `dataSource`: a connection of the check's own, since no pool is
   * connected yet. So once the Job and its log are gone, OneUptime Health
   * still says why the upgrade stopped, as it does for a migration that
   * failed (#13116).
   */
  public async refuseUpgrade(data: {
    error: unknown;
    dataSource: DataSource;
  }): Promise<void> {
    const run: MigrationRunState | null = this.run;

    if (
      !run ||
      run.runner !== MigrationRunRunner.MigrateJob ||
      run.status !== MigrationRunStatus.Running
    ) {
      return;
    }

    run.phase = MigrationRunPhase.MajorVersionCheck;
    this.useDataSource(data.dataSource);
    await this.end(run, MigrationRunStatus.Failed, data.error);
  }

  // The migrate Job took every step.
  public async finishJob(): Promise<void> {
    const run: MigrationRunState | null = this.run;

    if (
      !run ||
      run.runner !== MigrationRunRunner.MigrateJob ||
      run.status !== MigrationRunStatus.Running
    ) {
      return;
    }

    run.migrationName = null;
    run.migrationIndex = null;
    run.migrationTotal = null;

    await this.end(run, MigrationRunStatus.Done, null);
  }

  // Every write asked for so far is through.
  public async flush(): Promise<void> {
    if (this.progressWrite) {
      clearTimeout(this.progressWrite);
      this.progressWrite = null;
      await this.write();
      return;
    }

    await this.writing;
  }

  private newRun(
    runner: MigrationRunRunner,
    phase: MigrationRunPhase | null,
  ): MigrationRunState {
    return {
      id: ObjectID.generate().toString(),
      runner: runner,
      status: MigrationRunStatus.Running,
      phase: phase,
      migrationName: null,
      migrationIndex: null,
      migrationTotal: null,
      errorMessage: null,
    };
  }

  private enter(run: MigrationRunState, phase: MigrationRunPhase): void {
    run.phase = phase;
    run.migrationName = null;
    run.migrationIndex = null;
    run.migrationTotal = null;
    this.keepBeating();
    this.writeSoon();
  }

  private async end(
    run: MigrationRunState,
    status: MigrationRunStatus,
    error: unknown,
  ): Promise<void> {
    run.status = status;
    run.errorMessage =
      status === MigrationRunStatus.Failed ? describeError(error) : null;

    this.stopBeating();

    if (this.progressWrite) {
      clearTimeout(this.progressWrite);
      this.progressWrite = null;
    }

    await this.write();
  }

  private keepBeating(): void {
    if (this.heartbeat) {
      return;
    }

    this.heartbeat = setInterval((): void => {
      void this.write();
    }, this.heartbeatIntervalInMs);

    // A heartbeat never keeps a process alive.
    this.heartbeat.unref?.();
  }

  private stopBeating(): void {
    if (this.heartbeat) {
      clearInterval(this.heartbeat);
      this.heartbeat = null;
    }
  }

  private writeSoon(): void {
    if (this.progressWrite) {
      return;
    }

    this.progressWrite = setTimeout((): void => {
      this.progressWrite = null;
      void this.write();
    }, this.progressWriteDelayInMs);

    this.progressWrite.unref?.();
  }

  // One write at a time, in the order asked: never two of a run at once.
  private write(): Promise<void> {
    this.writing = this.writing.then(
      (): Promise<void> => {
        return this.writeNow();
      },
      (): Promise<void> => {
        return this.writeNow();
      },
    );

    return this.writing;
  }

  private async writeNow(): Promise<void> {
    const run: MigrationRunState | null = this.run;
    const dataSource: DataSource | null = this.dataSource;

    if (!run || !dataSource || !dataSource.isInitialized) {
      return;
    }

    try {
      // How a run ended is looked up for at once: it is its last write.
      if (
        !(await this.lookForTable(
          dataSource,
          run.status !== MigrationRunStatus.Running,
        ))
      ) {
        return;
      }

      await dataSource.query(UPSERT_RUN, [
        run.id,
        toText(this.appVersion, MAX_SHORT_TEXT_LENGTH) || "unknown",
        run.runner,
        toText(this.hostName, MAX_SHORT_TEXT_LENGTH),
        run.status,
        run.phase,
        run.migrationName,
        run.migrationIndex,
        run.migrationTotal,
        run.errorMessage,
      ]);

      if (!this.hasPruned) {
        this.hasPruned = true;
        await dataSource.query(PRUNE_RUNS);
      }
    } catch (error) {
      // Said once: the run goes on whether it is written or not.
      if (!this.hasWarned) {
        this.hasWarned = true;
        logger.warn(
          `Could not write how the migrations go to MigrationRun, so OneUptime Health cannot say it: ${
            error instanceof Error ? error.message : String(error)
          }`,
        );
      }
    }
  }

  /*
   * Whether MigrationRun exists: looked up again at most once a heartbeat
   * while it does not, unless it is due, so a fresh install's hundreds of
   * migrations ask PostgreSQL a few times, and never send it a statement
   * that fails.
   */
  private async lookForTable(
    dataSource: DataSource,
    isDue: boolean,
  ): Promise<boolean> {
    if (this.hasTable) {
      return true;
    }

    const now: number = this.now();

    if (
      !isDue &&
      this.tableLookedUpAt !== null &&
      now - this.tableLookedUpAt < this.heartbeatIntervalInMs
    ) {
      return false;
    }

    this.tableLookedUpAt = now;

    const rows: unknown = await dataSource.query(FIND_TABLE);

    this.hasTable =
      Array.isArray(rows) &&
      Boolean((rows[0] as { exists?: unknown } | undefined)?.exists);

    return this.hasTable;
  }
}

// The process's one recorder: every runner of a process takes its steps in it.
const MigrationRunRecorderInstance: MigrationRunRecorder =
  new MigrationRunRecorder();

export default MigrationRunRecorderInstance;
