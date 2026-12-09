import { PostgresMigrationWaitTimeoutMs } from "../../EnvironmentConfig";
import {
  getLockConnectionOptions,
  PostgresAdvisoryLockPolicy,
  PostgresAdvisoryLockWords,
  whilePostgresAdvisoryLockHeld,
} from "../../Utils/Database/PostgresAdvisoryLock";
import logger from "../../Utils/Logger";
import { DataSourceOptions } from "typeorm";

/*
 * Processes that apply the schema migrations take turns at them (#12890).
 *
 * WHY
 *
 * Every process that applies the schema migrations when it starts
 * (RUN_DATABASE_MIGRATIONS_ON_BOOT: docker compose, and the Helm chart with
 * migrate.enabled: false) ran them through TypeORM, which takes no lock.
 * Replicas that started together each read the same migration as pending and
 * ran it. The lock timeouts and retries usually got them through, but with
 * failed attempts in the log and in MigrationFailure, and a replica whose
 * CREATE TABLE lost the race failed and restarted: almost none of them say IF
 * NOT EXISTS.
 *
 * HOW
 *
 * SchemaMigrationRunner applies them while it holds a Postgres session-level
 * advisory lock, with a key of its own (the data and startup migrations hold
 * theirs). It reads first whether any migration is pending, and takes the
 * lock only then: every start but the first after an upgrade takes none and
 * waits for nothing. A process that finds the lock held waits, says so every
 * 30 s, and once it has the lock reads again what is pending: usually
 * nothing, as the other process applied it. A single runner - the Helm
 * chart's migrate Job - finds the lock free at once, and gives it up before
 * the data and startup migrations it runs next.
 *
 * The lock lives on a connection of its own, opened with the options of the
 * migration connection - the same database, directly in the migrate Job - as
 * the migrations need their single connection (SchemaMigrationRunner) while
 * it is held. That session sits idle the whole time, so it is set never to
 * end for being idle (the app's connections end after
 * DATABASE_IDLE_SESSION_TIMEOUT_MS, 5 minutes, which would hand the lock to
 * the next process in the middle of a long migration), and to notice within
 * about a minute a client that vanished with its machine.
 *
 * Released on every path: unlocked when the migrations succeed or fail, and
 * its connection closed after that whatever happened. When a process crashes,
 * Postgres ends its session and releases the lock with it.
 *
 * It is tried (pg_try_advisory_lock) once a second rather than waited for in
 * pg_advisory_lock: such a wait runs into lock_timeout every few seconds
 * (the migration connection's 2 s, the bundled Postgres's 3 s) and into the
 * statement timeouts, and each time logs an error in Postgres's log. A try
 * never waits, so no timeout applies. The data and startup migrations take
 * their turns the same way, through the same code
 * (whilePostgresAdvisoryLockHeld, #13032).
 *
 * BOUNDED
 *
 * A process waits for its turn at most DATABASE_MIGRATION_WAIT_TIMEOUT_MS (15
 * minutes; with 0 too, as a process that applies the migrations cannot start
 * without them), as one that waits for the migrate Job does
 * (SchemaMigrationWait). Then it fails with
 * SchemaMigrationRunnerLockTimeoutError, which names the session that holds
 * the lock. That is not a failed migration and is not recorded as one.
 *
 * A session-level lock needs its session. Through PgBouncer in transaction
 * mode one statement's server connection is not the next one's, so the
 * Helm chart refuses migrate.enabled: false with that pool mode
 * (templates/migrate-on-boot-guard.yaml).
 */

/*
 * Deterministic signed 64-bit key, next to the data migrations'
 * (DATA_MIGRATION_ADVISORY_LOCK_ID, ...297) and the startup migrations'
 * (STARTUP_MIGRATION_ADVISORY_LOCK_ID, ...298): none of the three waits for
 * another.
 */
export const SCHEMA_MIGRATION_ADVISORY_LOCK_ID: string = "8029466109966647299";

/*
 * How pg_locks lists it: an advisory lock on a bigint key has its high 32 bits
 * as classid, its low 32 bits as objid, and objsubid 1.
 */
export const SCHEMA_MIGRATION_ADVISORY_LOCK_CLASS_ID: number = 1869505762;
export const SCHEMA_MIGRATION_ADVISORY_LOCK_OBJ_ID: number = 2493087747;

// The wait when DATABASE_MIGRATION_WAIT_TIMEOUT_MS is 0.
const DEFAULT_WAIT_TIMEOUT_IN_MS: number = 15 * 60 * 1000;

/*
 * How long a process waits for its turn before it gives up, how often it
 * tries the lock while it waits, and how often it says that it still waits.
 */
export type SchemaMigrationRunnerLockPolicy = PostgresAdvisoryLockPolicy;

export const SCHEMA_MIGRATION_RUNNER_LOCK_POLICY: SchemaMigrationRunnerLockPolicy =
  {
    waitTimeoutInMs:
      PostgresMigrationWaitTimeoutMs > 0
        ? PostgresMigrationWaitTimeoutMs
        : DEFAULT_WAIT_TIMEOUT_IN_MS,
    pollIntervalInMs: 1000,
    logIntervalInMs: 30 * 1000,
  };

export class SchemaMigrationRunnerLockTimeoutError extends Error {
  public readonly waitedInMs: number;
  public readonly holder: string | null;

  public constructor(data: { waitedInMs: number; holder: string | null }) {
    super(
      `Gave up after ${Math.round(
        data.waitedInMs / 1000,
      )} s waiting for another OneUptime process to finish the schema migrations: it still holds the schema migration lock${
        data.holder ? ` (${data.holder})` : ""
      }. Processes that apply the schema migrations when they start (RUN_DATABASE_MIGRATIONS_ON_BOOT) take turns at them, so that two never apply the same one; look at that process's log. pg_locks lists the lock as an advisory lock with classid ${SCHEMA_MIGRATION_ADVISORY_LOCK_CLASS_ID} and objid ${SCHEMA_MIGRATION_ADVISORY_LOCK_OBJ_ID}. Started again, this process waits again, for at most DATABASE_MIGRATION_WAIT_TIMEOUT_MS.`,
    );
    this.name = "SchemaMigrationRunnerLockTimeoutError";
    this.waitedInMs = data.waitedInMs;
    this.holder = data.holder;
  }
}

// What the schema migration lock says while a process waits for it, and after.
const SCHEMA_MIGRATION_LOCK_WORDS: PostgresAdvisoryLockWords = {
  lock: "the schema migration lock",
  waiting: (data: {
    holder: string | null;
    waitTimeoutInMs: number;
  }): string => {
    return `Waiting for another OneUptime process to finish the schema migrations: it holds the schema migration lock${
      data.holder ? ` (${data.holder})` : ""
    }. This process applies them once that one is done, if any is still pending, and waits at most ${Math.round(
      data.waitTimeoutInMs / 1000,
    )} s.`;
  },
  stillWaiting: (data: {
    waitedInMs: number;
    waitTimeoutInMs: number;
  }): string => {
    return `Waiting for another OneUptime process to finish the schema migrations: ${Math.round(
      data.waitedInMs / 1000,
    )} s so far, at most ${Math.round(data.waitTimeoutInMs / 1000)} s.`;
  },
  timedOut: (data: { waitedInMs: number; holder: string | null }): Error => {
    return new SchemaMigrationRunnerLockTimeoutError(data);
  },
  lost: "The schema migration lock was no longer held by this process's session when it gave it up: another process may have applied schema migrations at the same time. Through PgBouncer in transaction mode a session-level lock does not hold: apply the migrations on a direct or session-pooled connection.",
};

export interface SchemaMigrationTurn {
  // The options of the migration connection.
  options: DataSourceOptions;
  // The migrations pending now, or null when that cannot be read.
  readPending: () => Promise<Array<string> | null>;
  // Applies the pending migrations; returns the names of those it applied.
  apply: () => Promise<Array<string>>;
}

export default class SchemaMigrationRunnerLock {
  /*
   * Applies the pending schema migrations in this process's turn: at once when
   * none is pending or no other process applies them, else once the one that
   * does is done.
   */
  public static async applyInTurn(
    turn: SchemaMigrationTurn,
    policy: SchemaMigrationRunnerLockPolicy = SCHEMA_MIGRATION_RUNNER_LOCK_POLICY,
  ): Promise<Array<string>> {
    const pending: Array<string> | null = await turn.readPending();

    if (pending && pending.length === 0) {
      return [];
    }

    return await this.whileHeld(
      turn.options,
      async (waitedInMs: number): Promise<Array<string>> => {
        const applied: Array<string> = await turn.apply();

        if (waitedInMs > 0 && applied.length === 0) {
          logger.info(
            `Another OneUptime process applied the schema migrations while this one waited ${Math.round(
              waitedInMs / 1000,
            )} s for its turn: none is pending now.`,
          );
        }

        return applied;
      },
      policy,
    );
  }

  /*
   * Runs `run` while this process holds the schema migration lock, on a
   * connection of its own opened with the options of the migration
   * connection, and passes it how long it waited for the lock (0 when the
   * lock was free). Gives the lock up and closes that connection whatever
   * `run` does.
   */
  public static async whileHeld<T>(
    options: DataSourceOptions,
    run: (waitedInMs: number) => Promise<T>,
    policy: SchemaMigrationRunnerLockPolicy = SCHEMA_MIGRATION_RUNNER_LOCK_POLICY,
  ): Promise<T> {
    return await whilePostgresAdvisoryLockHeld(
      {
        options: this.getDataSourceOptions(options),
        lockId: SCHEMA_MIGRATION_ADVISORY_LOCK_ID,
        policy: policy,
        words: SCHEMA_MIGRATION_LOCK_WORDS,
      },
      run,
    );
  }

  /*
   * The migration connection's options, without the migrations: the lock's
   * connection runs none, nor loads them.
   */
  public static getDataSourceOptions(
    options: DataSourceOptions,
  ): DataSourceOptions {
    return getLockConnectionOptions(options);
  }
}
