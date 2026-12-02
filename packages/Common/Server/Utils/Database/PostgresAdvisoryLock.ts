import logger from "../Logger";
import Sleep from "../../../Types/Sleep";
import { DataSource, QueryRunner } from "typeorm";

/*
 * Default maximum time to wait for a Postgres session advisory lock before
 * giving up with PostgresAdvisoryLockTimeoutError.
 */
export const DEFAULT_ADVISORY_LOCK_ACQUIRE_TIMEOUT_MS: number = 5 * 60 * 1000;

/*
 * Pause between lock retries when the runtime pool's own `lock_timeout`
 * (55P03) or `statement_timeout` (57014) cancels a waiting `pg_advisory_lock`
 * while another process is still holding the lock.
 */
export const DEFAULT_ADVISORY_LOCK_RETRY_DELAY_MS: number = 500;

const LOCK_WAIT_RETRYABLE_CODES: ReadonlyArray<string> = [
  "55P03", // lock_not_available (lock_timeout expired while waiting)
  "57014", // query_canceled (statement_timeout expired while waiting)
];

const SIGNED_INT64_PATTERN: RegExp = /^-?\d+$/;

export interface PostgresAdvisoryLockOptions {
  /* Deterministic signed 64-bit integer string passed to pg_advisory_lock($1::bigint). */
  lockId: string;
  /* Human-readable lock name used in logs and timeout errors. */
  lockName: string;
  /* Maximum wall-clock time to wait to acquire the lock (ms). */
  acquireTimeoutMs?: number | undefined;
  /* Pause between retry attempts after 55P03 / 57014 (ms). */
  retryDelayMs?: number | undefined;
}

export class PostgresAdvisoryLockTimeoutError extends Error {
  public readonly lockId: string;
  public readonly lockName: string;
  public readonly timeoutMs: number;

  public constructor(data: {
    lockId: string;
    lockName: string;
    timeoutMs: number;
  }) {
    super(
      `Timed out after ${data.timeoutMs}ms waiting to acquire Postgres advisory lock "${data.lockName}" (${data.lockId}).`,
    );
    this.name = "PostgresAdvisoryLockTimeoutError";
    this.lockId = data.lockId;
    this.lockName = data.lockName;
    this.timeoutMs = data.timeoutMs;
  }
}

function isRetryableLockWaitError(error: unknown): boolean {
  if (!error || typeof error !== "object") {
    return false;
  }

  const codes: Array<unknown> = [
    (error as { code?: unknown }).code,
    (error as { driverError?: { code?: unknown } }).driverError?.code,
  ];

  return codes.some((code: unknown): boolean => {
    return (
      typeof code === "string" && LOCK_WAIT_RETRYABLE_CODES.includes(code)
    );
  });
}

async function acquireLockOnceWithTimeout(
  queryRunner: QueryRunner,
  options: {
    lockId: string;
    lockName: string;
    remainingMs: number;
    totalTimeoutMs: number;
  },
): Promise<void> {
  let timer: ReturnType<typeof setTimeout> | null = null;
  let timedOut: boolean = false;

  const queryPromise: Promise<unknown> = queryRunner.query(
    "SELECT pg_advisory_lock($1::bigint)",
    [options.lockId],
  );

  /*
   * Guard against unhandled rejections or late lock acquisition if the
   * wall-clock timeout wins the race while the driver query is still pending.
   */
  void queryPromise.then(
    () => {
      if (timedOut) {
        logger.warn(
          `Postgres advisory lock "${options.lockName}" (${options.lockId}) resolved after timeout; releasing connection.`,
        );
      }
    },
    () => {
      // Handled by the awaited race below (or ignored if already timed out).
    },
  );

  const timeoutPromise: Promise<never> = new Promise<never>(
    (_resolve: (value: never) => void, reject: (reason: Error) => void) => {
      timer = setTimeout(() => {
        timedOut = true;
        reject(
          new PostgresAdvisoryLockTimeoutError({
            lockId: options.lockId,
            lockName: options.lockName,
            timeoutMs: options.totalTimeoutMs,
          }),
        );
      }, options.remainingMs);

      if (
        timer &&
        typeof (timer as { unref?: () => void }).unref === "function"
      ) {
        (timer as { unref: () => void }).unref();
      }
    },
  );

  try {
    await Promise.race([queryPromise, timeoutPromise]);
  } finally {
    if (timer !== null) {
      clearTimeout(timer);
    }
  }
}

/*
 * Serializes `fn` across processes using a Postgres session-level advisory
 * lock (`pg_advisory_lock` / `pg_advisory_unlock`) on a dedicated pinned
 * `QueryRunner` connection.
 *
 * Because runtime pools enforce a short `lock_timeout` (default 3s), a waiter
 * blocked behind a longer-running holder receives SQLSTATE 55P03 (or 57014)
 * rather than blocking indefinitely. This helper retries cleanly on those
 * transient wait timeouts up to `acquireTimeoutMs`, and ALSO caps any
 * unbounded wait (e.g. when `lock_timeout = 0`) with a wall-clock timeout.
 * The lock is always unlocked and the dedicated `QueryRunner` released in
 * `finally`.
 */
export async function withPostgresAdvisoryLock<T>(
  dataSource: DataSource,
  options: PostgresAdvisoryLockOptions,
  fn: () => Promise<T>,
): Promise<T> {
  if (!SIGNED_INT64_PATTERN.test(options.lockId)) {
    throw new Error(
      `Invalid Postgres advisory lock ID "${options.lockId}" for "${options.lockName}": must be a signed 64-bit integer string.`,
    );
  }

  const acquireTimeoutMs: number = Math.max(
    1,
    options.acquireTimeoutMs ?? DEFAULT_ADVISORY_LOCK_ACQUIRE_TIMEOUT_MS,
  );
  const retryDelayMs: number = Math.max(
    0,
    options.retryDelayMs ?? DEFAULT_ADVISORY_LOCK_RETRY_DELAY_MS,
  );

  const queryRunner: QueryRunner = dataSource.createQueryRunner();
  let lockAcquired: boolean = false;

  try {
    await queryRunner.connect();

    const deadline: number = Date.now() + acquireTimeoutMs;

    while (!lockAcquired) {
      const remainingMs: number = deadline - Date.now();

      if (remainingMs <= 0) {
        throw new PostgresAdvisoryLockTimeoutError({
          lockId: options.lockId,
          lockName: options.lockName,
          timeoutMs: acquireTimeoutMs,
        });
      }

      try {
        await acquireLockOnceWithTimeout(queryRunner, {
          lockId: options.lockId,
          lockName: options.lockName,
          remainingMs,
          totalTimeoutMs: acquireTimeoutMs,
        });
        lockAcquired = true;
      } catch (err) {
        if (err instanceof PostgresAdvisoryLockTimeoutError) {
          throw err;
        }

        if (!isRetryableLockWaitError(err)) {
          throw err;
        }

        const remainingAfterFailureMs: number = deadline - Date.now();

        if (remainingAfterFailureMs <= 0) {
          throw new PostgresAdvisoryLockTimeoutError({
            lockId: options.lockId,
            lockName: options.lockName,
            timeoutMs: acquireTimeoutMs,
          });
        }

        logger.debug(
          `Waiting for Postgres advisory lock "${options.lockName}" (${options.lockId}) held by another process...`,
        );

        const pauseMs: number = Math.min(retryDelayMs, remainingAfterFailureMs);
        if (pauseMs > 0) {
          await Sleep.sleep(pauseMs);
        }
      }
    }

    return await fn();
  } finally {
    if (lockAcquired) {
      try {
        const unlockRows: unknown = await queryRunner.query(
          "SELECT pg_advisory_unlock($1::bigint)",
          [options.lockId],
        );

        if (
          Array.isArray(unlockRows) &&
          unlockRows[0] &&
          typeof unlockRows[0] === "object" &&
          (unlockRows[0] as { pg_advisory_unlock?: unknown })
            .pg_advisory_unlock === false
        ) {
          logger.warn(
            `Postgres advisory lock "${options.lockName}" (${options.lockId}) was not held by this session at unlock time (if connecting through PgBouncer in transaction pool mode, run migrations on a direct or session-pooled connection).`,
          );
        }
      } catch (unlockErr) {
        logger.error(
          `Failed to release Postgres advisory lock "${options.lockName}" (${options.lockId}):`,
        );
        logger.error(unlockErr);
      }
    }

    try {
      await queryRunner.release();
    } catch (releaseErr) {
      logger.error(
        `Failed to release QueryRunner for Postgres advisory lock "${options.lockName}":`,
      );
      logger.error(releaseErr);
    }
  }
}
