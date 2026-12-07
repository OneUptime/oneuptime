import logger from "../Logger";
import Sleep from "../../../Types/Sleep";
import { DataSource, DataSourceOptions, QueryRunner } from "typeorm";

/*
 * PROCESSES THAT TAKE TURNS UNDER A POSTGRES SESSION ADVISORY LOCK.
 *
 * Processes that run the migrations when they start (docker compose, and
 * the Helm chart with migrate.enabled: false) take turns at them, each kind
 * under a lock of its own: the schema migrations
 * (SchemaMigrationRunnerLock), the data migrations (DataMigration) and the
 * startup migrations (StartupMigration).
 *
 * The lock lives on a connection of its own, opened with the options of the
 * connection the work runs on, as the work needs its connections while the
 * lock is held. That session sits idle the whole time, so it is set never
 * to end for being idle - the app's connections end after
 * DATABASE_IDLE_SESSION_TIMEOUT_MS, 5 minutes, which handed the lock to the
 * next process in the middle of a long migration, and that one ran the same
 * migration again beside it (#13032) - and to notice within about a minute
 * a client that vanished with its machine.
 *
 * It is tried (pg_try_advisory_lock) once a second rather than waited for
 * in pg_advisory_lock: such a wait runs into lock_timeout every few seconds
 * (the app's 3 s, the migration connection's 2 s) and into the statement
 * timeouts, and each time logs an error in Postgres's log (#13032). A try
 * never waits, so no timeout applies. A process that finds the lock held
 * says so, and which session holds it, then every 30 s while it waits, and
 * it waits at most so long: then it gives up with an error naming that
 * session.
 *
 * Released on every path: unlocked when the work succeeds or fails, and its
 * connection closed after that whatever happened. When a process crashes,
 * Postgres ends its session and releases the lock with it.
 *
 * A session-level lock needs its session. Through PgBouncer in transaction
 * mode one statement's server connection is not the next one's, and the
 * lock does not hold: giving it up says so.
 */

// How long withPostgresAdvisoryLock waits for its turn, unless told.
export const DEFAULT_ADVISORY_LOCK_ACQUIRE_TIMEOUT_MS: number = 5 * 60 * 1000;

// How often a process that waits tries the lock.
export const DEFAULT_ADVISORY_LOCK_POLL_INTERVAL_MS: number = 1000;

// How often it says that it still waits.
export const DEFAULT_ADVISORY_LOCK_LOG_INTERVAL_MS: number = 30 * 1000;

const SIGNED_INT64_PATTERN: RegExp = /^-?\d+$/;

/*
 * Set on the lock's session: it never ends for being idle (where Postgres
 * has idle_session_timeout, 14 and later), and Postgres probes its client
 * after 30 s of silence, every 10 s, three times.
 */
const PREPARE_LOCK_SESSION_SQL: string = `SELECT set_config('tcp_keepalives_idle', '30', false),
  set_config('tcp_keepalives_interval', '10', false),
  set_config('tcp_keepalives_count', '3', false),
  CASE WHEN current_setting('idle_session_timeout', true) IS NULL THEN NULL
    ELSE set_config('idle_session_timeout', '0', false) END`;

const TWO_TO_THE_32: bigint = BigInt(4294967296);

/*
 * How pg_locks lists an advisory lock on a bigint key: its high 32 bits as
 * classid and its low 32 bits as objid (with objsubid 1), both unsigned.
 */
export const getAdvisoryLockParts: (lockId: string) => {
  classId: number;
  objId: number;
} = (lockId: string): { classId: number; objId: number } => {
  const signed: bigint = BigInt(lockId);
  const key: bigint =
    signed < BigInt(0) ? signed + TWO_TO_THE_32 * TWO_TO_THE_32 : signed;

  return {
    classId: Number(key / TWO_TO_THE_32),
    objId: Number(key % TWO_TO_THE_32),
  };
};

export interface PostgresAdvisoryLockPolicy {
  // How long a process waits for its turn before it gives up.
  waitTimeoutInMs: number;
  // How often it tries the lock while it waits.
  pollIntervalInMs: number;
  // How often it says that it still waits.
  logIntervalInMs: number;
}

// What a lock says, in the words of the work it keeps apart.
export interface PostgresAdvisoryLockWords {
  // The lock, as its warnings name it: "the schema migration lock".
  lock: string;
  // Said once the lock is found held, with the session that holds it when that can be told.
  waiting: (data: { holder: string | null; waitTimeoutInMs: number }) => string;
  // Said every logIntervalInMs after that.
  stillWaiting: (data: {
    waitedInMs: number;
    waitTimeoutInMs: number;
  }) => string;
  // Thrown when the wait runs out.
  timedOut: (data: { waitedInMs: number; holder: string | null }) => Error;
  // Warned when the lock was no longer held by its session when it was given up.
  lost: string;
}

export interface PostgresAdvisoryLockTurn {
  // The options of the lock's own connection (getLockConnectionOptions).
  options: DataSourceOptions;
  // Deterministic signed 64-bit key.
  lockId: string;
  policy: PostgresAdvisoryLockPolicy;
  words: PostgresAdvisoryLockWords;
}

/*
 * The options of the connection the work runs on, without its entities and
 * migrations: the lock's connection runs none, nor loads them.
 */
export function getLockConnectionOptions(
  options: DataSourceOptions,
): DataSourceOptions {
  return {
    ...options,
    entities: [],
    migrations: [],
    subscribers: [],
    migrationsRun: false,
    synchronize: false,
  } as DataSourceOptions;
}

/*
 * Runs `run` while this process holds the advisory lock `turn.lockId`, on a
 * connection of its own opened with `turn.options`, and passes it how long
 * it waited for the lock (0 when the lock was free). Gives the lock up and
 * closes that connection whatever `run` does.
 */
export async function whilePostgresAdvisoryLockHeld<T>(
  turn: PostgresAdvisoryLockTurn,
  run: (waitedInMs: number) => Promise<T>,
): Promise<T> {
  const lockSource: DataSource = new DataSource(turn.options);

  await lockSource.initialize();

  let queryRunner: QueryRunner | null = null;
  let held: boolean = false;

  try {
    queryRunner = lockSource.createQueryRunner();
    await queryRunner.connect();
    await prepareSession(queryRunner, turn.words);

    const waitedInMs: number = await acquire(queryRunner, turn);
    held = true;

    return await run(waitedInMs);
  } finally {
    if (held && queryRunner) {
      await unlock(queryRunner, turn);
    }

    // A failure to close must not replace the run's own outcome.
    if (queryRunner) {
      await queryRunner.release().catch((error: unknown) => {
        logger.warn(
          `Could not release ${turn.words.lock}'s connection: ${getErrorMessage(
            error,
          )}`,
        );
      });
    }

    await lockSource.destroy().catch((error: unknown) => {
      logger.warn(
        `Could not close ${turn.words.lock}'s connection: ${getErrorMessage(
          error,
        )}`,
      );
    });
  }
}

/*
 * Takes the lock, trying it every pollIntervalInMs until it is free or
 * waitTimeoutInMs has passed. Returns how long that took: 0 when it was free.
 */
async function acquire(
  queryRunner: QueryRunner,
  turn: PostgresAdvisoryLockTurn,
): Promise<number> {
  const policy: PostgresAdvisoryLockPolicy = turn.policy;
  const startedAt: number = Date.now();
  let saidAt: number | null = null;

  for (;;) {
    if (await tryLock(queryRunner, turn.lockId)) {
      return saidAt === null ? 0 : Math.max(1, Date.now() - startedAt);
    }

    const waitedInMs: number = Date.now() - startedAt;

    if (waitedInMs >= policy.waitTimeoutInMs) {
      throw turn.words.timedOut({
        waitedInMs: waitedInMs,
        holder: await describeHolder(queryRunner, turn.lockId),
      });
    }

    if (saidAt === null) {
      logger.info(
        turn.words.waiting({
          holder: await describeHolder(queryRunner, turn.lockId),
          waitTimeoutInMs: policy.waitTimeoutInMs,
        }),
      );
      saidAt = Date.now();
    } else if (Date.now() - saidAt >= policy.logIntervalInMs) {
      logger.info(
        turn.words.stillWaiting({
          waitedInMs: waitedInMs,
          waitTimeoutInMs: policy.waitTimeoutInMs,
        }),
      );
      saidAt = Date.now();
    }

    await Sleep.sleep(
      Math.max(
        0,
        Math.min(policy.pollIntervalInMs, policy.waitTimeoutInMs - waitedInMs),
      ),
    );
  }
}

async function tryLock(
  queryRunner: QueryRunner,
  lockId: string,
): Promise<boolean> {
  const rows: unknown = await queryRunner.query(
    `SELECT pg_try_advisory_lock($1::bigint) AS "locked"`,
    [lockId],
  );

  return (
    Array.isArray(rows) &&
    (rows[0] as { locked?: unknown } | undefined)?.locked === true
  );
}

/*
 * Best-effort: a failure costs the session's settings, never the work. The
 * lock still holds for work shorter than the idle timeout.
 */
async function prepareSession(
  queryRunner: QueryRunner,
  words: PostgresAdvisoryLockWords,
): Promise<void> {
  try {
    await queryRunner.query(PREPARE_LOCK_SESSION_SQL);
  } catch (error) {
    logger.warn(
      `Could not set ${words.lock}'s session to stay open while it is idle: ${getErrorMessage(
        error,
      )}`,
    );
  }
}

async function unlock(
  queryRunner: QueryRunner,
  turn: PostgresAdvisoryLockTurn,
): Promise<void> {
  try {
    const rows: unknown = await queryRunner.query(
      `SELECT pg_advisory_unlock($1::bigint) AS "unlocked"`,
      [turn.lockId],
    );

    if (
      Array.isArray(rows) &&
      (rows[0] as { unlocked?: unknown } | undefined)?.unlocked === false
    ) {
      logger.warn(turn.words.lost);
    }
  } catch (error) {
    // Closing the connection, next, releases it all the same.
    logger.warn(
      `Could not give up ${turn.words.lock} (closing its connection releases it): ${getErrorMessage(
        error,
      )}`,
    );
  }
}

/*
 * Which session holds the lock, as far as this one can see:
 * "Postgres session 4711 from 10.0.3.7". Best-effort: null when it cannot
 * tell.
 */
async function describeHolder(
  queryRunner: QueryRunner,
  lockId: string,
): Promise<string | null> {
  try {
    const parts: { classId: number; objId: number } =
      getAdvisoryLockParts(lockId);

    const rows: unknown = await queryRunner.query(
      `SELECT l.pid AS "pid", host(a.client_addr) AS "client"
           FROM pg_locks l
           LEFT JOIN pg_stat_activity a ON a.pid = l.pid
          WHERE l.locktype = 'advisory' AND l.granted
            AND l.database = (SELECT oid FROM pg_database WHERE datname = current_database())
            AND l.classid = $1 AND l.objid = $2 AND l.objsubid = 1
          LIMIT 1`,
      [parts.classId, parts.objId],
    );

    const row: { pid?: unknown; client?: unknown } | undefined = Array.isArray(
      rows,
    )
      ? (rows[0] as { pid?: unknown; client?: unknown } | undefined)
      : undefined;

    if (!row || row.pid === null || row.pid === undefined) {
      return null;
    }

    return `Postgres session ${String(row.pid)}${
      typeof row.client === "string" && row.client ? ` from ${row.client}` : ""
    }`;
  } catch {
    return null;
  }
}

function getErrorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function capitalize(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1);
}

export interface PostgresAdvisoryLockOptions {
  // Deterministic signed 64-bit integer string: the lock's key.
  lockId: string;
  // The lock, as messages name it: "the data migration lock".
  lock: string;
  // What it keeps apart, as messages name it: "the data migrations".
  work: string;
  // How long a process waits for its turn before it gives up (ms).
  acquireTimeoutMs?: number | undefined;
  // How often it tries the lock while it waits (ms).
  pollIntervalMs?: number | undefined;
  // How often it says that it still waits (ms).
  logIntervalMs?: number | undefined;
}

export class PostgresAdvisoryLockTimeoutError extends Error {
  public readonly lockId: string;
  public readonly waitedInMs: number;
  // The session that holds the lock, when it could be told.
  public readonly holder: string | null;

  public constructor(data: {
    lockId: string;
    lock: string;
    work: string;
    waitedInMs: number;
    holder: string | null;
  }) {
    const parts: { classId: number; objId: number } = getAdvisoryLockParts(
      data.lockId,
    );

    super(
      `Gave up after ${Math.round(
        data.waitedInMs / 1000,
      )} s waiting for another OneUptime process to finish ${data.work}: it still holds ${data.lock}${
        data.holder ? ` (${data.holder})` : ""
      }. Processes that run ${data.work} take turns at them, so that two never run the same one at once; look at that process's log. pg_locks lists the lock as an advisory lock with classid ${parts.classId} and objid ${parts.objId}.`,
    );
    this.name = "PostgresAdvisoryLockTimeoutError";
    this.lockId = data.lockId;
    this.waitedInMs = data.waitedInMs;
    this.holder = data.holder;
  }
}

/*
 * Runs `fn` in this process's turn under the advisory lock `options.lockId`,
 * on a connection of its own opened with the options of `dataSource`
 * (whilePostgresAdvisoryLockHeld): at once when no other process holds it,
 * else once the one that does is done. Gives up after acquireTimeoutMs with
 * PostgresAdvisoryLockTimeoutError.
 */
export async function withPostgresAdvisoryLock<T>(
  dataSource: DataSource,
  options: PostgresAdvisoryLockOptions,
  fn: () => Promise<T>,
): Promise<T> {
  if (!SIGNED_INT64_PATTERN.test(options.lockId)) {
    throw new Error(
      `Invalid Postgres advisory lock ID "${options.lockId}" for ${options.lock}: must be a signed 64-bit integer string.`,
    );
  }

  const words: PostgresAdvisoryLockWords = {
    lock: options.lock,
    waiting: (data: {
      holder: string | null;
      waitTimeoutInMs: number;
    }): string => {
      return `Waiting for another OneUptime process to finish ${options.work}: it holds ${options.lock}${
        data.holder ? ` (${data.holder})` : ""
      }. This process takes its turn once that one is done, and waits at most ${Math.round(
        data.waitTimeoutInMs / 1000,
      )} s.`;
    },
    stillWaiting: (data: {
      waitedInMs: number;
      waitTimeoutInMs: number;
    }): string => {
      return `Waiting for another OneUptime process to finish ${options.work}: ${Math.round(
        data.waitedInMs / 1000,
      )} s so far, at most ${Math.round(data.waitTimeoutInMs / 1000)} s.`;
    },
    timedOut: (data: { waitedInMs: number; holder: string | null }): Error => {
      return new PostgresAdvisoryLockTimeoutError({
        lockId: options.lockId,
        lock: options.lock,
        work: options.work,
        waitedInMs: data.waitedInMs,
        holder: data.holder,
      });
    },
    lost: `${capitalize(options.lock)} was no longer held by this process's session when it gave it up: another process may have run ${options.work} at the same time. Through PgBouncer in transaction mode a session-level lock does not hold: run ${options.work} on a direct or session-pooled connection.`,
  };

  return await whilePostgresAdvisoryLockHeld(
    {
      options: getLockConnectionOptions(dataSource.options),
      lockId: options.lockId,
      policy: {
        waitTimeoutInMs: Math.max(
          1,
          options.acquireTimeoutMs ?? DEFAULT_ADVISORY_LOCK_ACQUIRE_TIMEOUT_MS,
        ),
        pollIntervalInMs: Math.max(
          1,
          options.pollIntervalMs ?? DEFAULT_ADVISORY_LOCK_POLL_INTERVAL_MS,
        ),
        logIntervalInMs: Math.max(
          1,
          options.logIntervalMs ?? DEFAULT_ADVISORY_LOCK_LOG_INTERVAL_MS,
        ),
      },
      words: words,
    },
    (): Promise<T> => {
      return fn();
    },
  );
}
