import Redis, { ClientType } from "./Redis";
import {
  Mutex,
  LockOptions,
  Semaphore as RedisSemaphore,
  TimeoutError,
} from "redis-semaphore";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import Telemetry from "../Utils/Telemetry";
import AppMetrics from "../Utils/Telemetry/AppMetrics";
import SpanUtil from "../Utils/Telemetry/SpanUtil";

export { TimeoutError as SemaphoreLockTimeoutError } from "redis-semaphore";

export type SemaphoreMutex = Mutex;
export type SemaphorePermit = RedisSemaphore;

// Where a lock taken by lock() lives in Valkey, and how long it lasts each time.
interface HeldLock {
  key: string;
  namespace: string;
  lockTimeout: number;
}

/*
 * How long a waiter waits between two tries of a lock or a permit someone
 * else holds, when its caller does not say: drawn for each call between
 * these two, so a waiter tries at most 20 times a second, and waiters that
 * started together do not try in step. Every try is a command to Valkey.
 * redis-semaphore's own default of 10 ms had each waiter send up to 100 of
 * them a second for as long as it waited (#12181), and locks are waited on
 * in bursts, when Valkey is busiest. A caller that needs a lock handed over
 * sooner sets retryInterval.
 */
export const DEFAULT_RETRY_INTERVAL_MIN_IN_MS: number = 50;
export const DEFAULT_RETRY_INTERVAL_MAX_IN_MS: number = 100;

/*
 * The wait between tries for a caller that gave none. A caller that tries
 * once gets none either: redis-semaphore waits the interval even after its
 * last try, so that caller keeps the library's 10 ms rather than waiting up
 * to 100 ms to hear that the lock is taken.
 */
function defaultRetryInterval(
  acquireAttemptsLimit: number | undefined,
): number | undefined {
  if (acquireAttemptsLimit === 1) {
    return undefined;
  }

  return (
    DEFAULT_RETRY_INTERVAL_MIN_IN_MS +
    Math.floor(
      Math.random() *
        (DEFAULT_RETRY_INTERVAL_MAX_IN_MS -
          DEFAULT_RETRY_INTERVAL_MIN_IN_MS +
          1),
    )
  );
}

const UUID_PATTERN: RegExp =
  /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/i;

function boundedSemaphoreNamespace(namespace: string): string {
  if (!namespace || UUID_PATTERN.test(namespace)) {
    return "dynamic";
  }

  return namespace.length > 64 ? namespace.slice(0, 64) : namespace;
}

function recordSemaphoreAcquire(data: {
  kind: "lock" | "permit";
  namespace: string;
  outcome: "acquired" | "timeout" | "error";
  durationMs: number;
}): void {
  try {
    if (
      typeof Telemetry.isMetricsEnabled !== "function" ||
      !Telemetry.isMetricsEnabled()
    ) {
      return;
    }

    const attrs: Record<string, string> = {
      "semaphore.kind": data.kind,
      "semaphore.namespace": boundedSemaphoreNamespace(data.namespace),
      outcome: data.outcome,
    };

    if (typeof AppMetrics.getSemaphoreAcquireCounter === "function") {
      AppMetrics.getSemaphoreAcquireCounter().add(1, attrs);
    }

    if (typeof AppMetrics.getSemaphoreAcquireDuration === "function") {
      AppMetrics.getSemaphoreAcquireDuration().record(
        Math.max(0, data.durationMs),
        attrs,
      );
    }
  } catch {
    // Metrics must never disrupt lock acquisition.
  }
}

function recordSemaphoreLockLost(
  kind: "lock" | "permit",
  namespace: string,
): void {
  try {
    if (
      typeof Telemetry.isMetricsEnabled === "function" &&
      Telemetry.isMetricsEnabled() &&
      typeof AppMetrics.getSemaphoreLockLostCounter === "function"
    ) {
      AppMetrics.getSemaphoreLockLostCounter().add(1, {
        "semaphore.kind": kind,
        "semaphore.namespace": boundedSemaphoreNamespace(namespace),
      });
    }
  } catch {
    // Metrics must never disrupt lock-lost callbacks.
  }
}

export default class Semaphore {
  // The locks lock() took, for keepLock to hold for longer.
  private static heldLocks: WeakMap<SemaphoreMutex, HeldLock> = new WeakMap<
    SemaphoreMutex,
    HeldLock
  >();

  // returns the mutex id
  @CaptureSpan()
  public static async lock(data: {
    key: string;
    namespace: string;
    lockTimeout?: number | undefined;
    acquireTimeout?: number | undefined;
    acquireAttemptsLimit?: number | undefined;
    // Between tries of a held lock; 50 to 100 ms, drawn, when not given.
    retryInterval?: number | undefined;
    /*
     * How often a held lock is re-asserted. redis-semaphore defaults to 80%
     * of lockTimeout, which is also how long `mutex.isAcquired` can go on
     * reading true after the lock was lost (a Valkey restart, an eviction):
     * it only changes when a refresh fails. A holder that polls isAcquired
     * between steps wants this well under lockTimeout. 0 never re-asserts
     * it: the lock lasts lockTimeout at most, so one a holder never gives
     * back (its work failed half way) runs out instead of being held for as
     * long as the process lives.
     */
    refreshInterval?: number | undefined;
    /*
     * Called when a refresh finds the lock gone. By default redis-semaphore
     * throws from its refresh timer, which nothing can catch and which ends
     * up as an unhandled rejection; a long-running holder should pass one.
     */
    onLockLost?: ((err: Error) => void) | undefined;
  }): Promise<SemaphoreMutex> {
    SpanUtil.addAttributesToCurrentSpan({
      "semaphore.kind": "lock",
      "semaphore.namespace": boundedSemaphoreNamespace(data.namespace),
    });

    if (!data.lockTimeout) {
      data.lockTimeout = 5000;
    }

    const { key } = data;

    const client: ClientType | null = Redis.getClient();

    if (!client) {
      recordSemaphoreAcquire({
        kind: "lock",
        namespace: data.namespace,
        outcome: "error",
        durationMs: 0,
      });
      throw new Error("Redis client is not connected");
    }

    const lockOptions: LockOptions = {};

    if (data.lockTimeout) {
      lockOptions.lockTimeout = data.lockTimeout;
    }

    if (data.acquireTimeout) {
      lockOptions.acquireTimeout = data.acquireTimeout;
    }

    if (data.acquireAttemptsLimit) {
      lockOptions.acquireAttemptsLimit = data.acquireAttemptsLimit;
    }

    const retryInterval: number | undefined =
      data.retryInterval || defaultRetryInterval(data.acquireAttemptsLimit);

    if (retryInterval) {
      lockOptions.retryInterval = retryInterval;
    }

    if (data.refreshInterval !== undefined) {
      lockOptions.refreshInterval = data.refreshInterval;
    }

    if (data.onLockLost) {
      const userOnLockLost: (err: Error) => void = data.onLockLost;
      lockOptions.onLockLost =
        typeof Telemetry.isMetricsEnabled === "function" &&
        Telemetry.isMetricsEnabled()
          ? (err: Error): void => {
              recordSemaphoreLockLost("lock", data.namespace);
              userOnLockLost(err);
            }
          : userOnLockLost;
    }

    const mutex: SemaphoreMutex = new Mutex(
      client,
      data.namespace + "-" + key,
      lockOptions,
    );

    const startNs: bigint = process.hrtime.bigint();
    try {
      await mutex.acquire();
      recordSemaphoreAcquire({
        kind: "lock",
        namespace: data.namespace,
        outcome: "acquired",
        durationMs: Number(process.hrtime.bigint() - startNs) / 1e6,
      });
    } catch (err) {
      const isTimeout: boolean =
        err instanceof TimeoutError ||
        (err as { name?: string })?.name === "TimeoutError";
      recordSemaphoreAcquire({
        kind: "lock",
        namespace: data.namespace,
        outcome: isTimeout ? "timeout" : "error",
        durationMs: Number(process.hrtime.bigint() - startNs) / 1e6,
      });
      throw err;
    }

    Semaphore.heldLocks.set(mutex, {
      key: data.namespace + "-" + key,
      namespace: data.namespace,
      lockTimeout: data.lockTimeout,
    });

    return mutex;
  }

  /*
   * Holds a lock taken with lock() for another lockTimeout from now, at a
   * step its holder picks - between the pages of a long check, say - rather
   * than on a timer (refreshInterval): a lock its holder stops keeping still
   * runs out lockTimeout after it was last kept, so one whose work failed
   * half way is never held for as long as the process lives.
   *
   * True when the lock was still this holder's, and now lasts another
   * lockTimeout. False when it was given back, ran out or was lost (a Valkey
   * restart): another holder may have it now. Throws when Valkey cannot be
   * reached.
   */
  @CaptureSpan()
  public static async keepLock(mutex: SemaphoreMutex): Promise<boolean> {
    const held: HeldLock | undefined = Semaphore.heldLocks.get(mutex);

    if (!held) {
      throw new Error("Only a lock taken with Semaphore.lock can be kept.");
    }

    if (!mutex.isAcquired) {
      return false;
    }

    const client: ClientType | null = Redis.getClient();

    if (!client) {
      throw new Error("Redis client is not connected");
    }

    /*
     * The same lock, named by the identifier it was taken with: trying to
     * take it re-asserts it for another lockTimeout when Valkey still holds
     * it for this holder, and fails when it does not (redis-semaphore's
     * acquiredExternally). Never refreshed on a timer either.
     */
    const kept: SemaphoreMutex = new Mutex(client, held.key, {
      identifier: mutex.identifier,
      acquiredExternally: true,
      lockTimeout: held.lockTimeout,
      refreshInterval: 0,
    });

    const stillHeld: boolean = await kept.tryAcquire();
    if (!stillHeld) {
      recordSemaphoreLockLost("lock", held.namespace);
    }
    return stillHeld;
  }

  @CaptureSpan()
  public static async release(mutex: SemaphoreMutex): Promise<void> {
    await mutex.release();
  }

  /**
   * Acquire one permit from a distributed, fixed-size concurrency pool.
   * Unlike lock(), up to `limit` callers may hold the key simultaneously.
   */
  @CaptureSpan()
  public static async acquirePermit(data: {
    key: string;
    namespace: string;
    limit: number;
    lockTimeout?: number | undefined;
    acquireTimeout?: number | undefined;
    acquireAttemptsLimit?: number | undefined;
    // Between tries of a full pool; 50 to 100 ms, drawn, when not given.
    retryInterval?: number | undefined;
    /*
     * Called when a held permit could not be refreshed and has lapsed. By
     * default redis-semaphore throws from its refresh timer, which nothing
     * can catch; a holder that runs for long should pass one.
     */
    onLockLost?: ((err: Error) => void) | undefined;
  }): Promise<SemaphorePermit> {
    SpanUtil.addAttributesToCurrentSpan({
      "semaphore.kind": "permit",
      "semaphore.namespace": boundedSemaphoreNamespace(data.namespace),
    });

    if (!Number.isInteger(data.limit) || data.limit <= 0) {
      throw new Error("Semaphore permit limit must be a positive integer");
    }

    const client: ClientType | null = Redis.getClient();

    if (!client) {
      recordSemaphoreAcquire({
        kind: "permit",
        namespace: data.namespace,
        outcome: "error",
        durationMs: 0,
      });
      throw new Error("Redis client is not connected");
    }

    const lockOptions: LockOptions = {
      lockTimeout: data.lockTimeout || 5000,
    };

    if (data.acquireTimeout !== undefined) {
      lockOptions.acquireTimeout = data.acquireTimeout;
    }

    if (data.acquireAttemptsLimit !== undefined) {
      lockOptions.acquireAttemptsLimit = data.acquireAttemptsLimit;
    }

    const retryInterval: number | undefined =
      data.retryInterval !== undefined
        ? data.retryInterval
        : defaultRetryInterval(data.acquireAttemptsLimit);

    if (retryInterval !== undefined) {
      lockOptions.retryInterval = retryInterval;
    }

    if (data.onLockLost) {
      const userOnLockLost: (err: Error) => void = data.onLockLost;
      lockOptions.onLockLost =
        typeof Telemetry.isMetricsEnabled === "function" &&
        Telemetry.isMetricsEnabled()
          ? (err: Error): void => {
              recordSemaphoreLockLost("permit", data.namespace);
              userOnLockLost(err);
            }
          : userOnLockLost;
    }

    const permit: SemaphorePermit = new RedisSemaphore(
      client,
      `${data.namespace}-${data.key}`,
      data.limit,
      lockOptions,
    );

    const startNs: bigint = process.hrtime.bigint();
    try {
      await permit.acquire();
      recordSemaphoreAcquire({
        kind: "permit",
        namespace: data.namespace,
        outcome: "acquired",
        durationMs: Number(process.hrtime.bigint() - startNs) / 1e6,
      });
    } catch (err) {
      const isTimeout: boolean =
        err instanceof TimeoutError ||
        (err as { name?: string })?.name === "TimeoutError";
      recordSemaphoreAcquire({
        kind: "permit",
        namespace: data.namespace,
        outcome: isTimeout ? "timeout" : "error",
        durationMs: Number(process.hrtime.bigint() - startNs) / 1e6,
      });
      throw err;
    }

    return permit;
  }

  @CaptureSpan()
  public static async releasePermit(permit: SemaphorePermit): Promise<void> {
    await permit.release();
  }
}
