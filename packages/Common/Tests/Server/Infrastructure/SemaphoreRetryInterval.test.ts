import Redis, { ClientType } from "../../../Server/Infrastructure/Redis";
import Semaphore, {
  DEFAULT_RETRY_INTERVAL_MAX_IN_MS,
  DEFAULT_RETRY_INTERVAL_MIN_IN_MS,
  SemaphoreLockTimeoutError,
} from "../../../Server/Infrastructure/Semaphore";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * How often a waiter asks Valkey again for a lock someone else holds
 * (#12181). Every try is a command to Valkey. redis-semaphore's own default
 * of 10 ms had each waiter send up to 100 of them a second for as long as
 * it waited, and locks are waited on in bursts. Here the real
 * redis-semaphore waits a second for a lock that stays held, and the tries
 * it made are counted.
 */

// A Valkey in which the lock is always someone else's: every try fails.
class HeldLockValkey {
  public tries: number = 0;

  // A mutex's try: SET key id PX ms NX, answered nil while someone holds it.
  public async set(): Promise<null> {
    this.tries++;
    return null;
  }

  // A permit's try: the acquire script, answered 0 while the pool is full.
  public async evalsha(): Promise<number> {
    this.tries++;
    return 0;
  }
}

function heldLockValkey(): HeldLockValkey {
  const valkey: HeldLockValkey = new HeldLockValkey();
  jest
    .spyOn(Redis, "getClient")
    .mockReturnValue(valkey as unknown as ClientType);
  return valkey;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("Semaphore waits between tries of a held lock", () => {
  test("waits between 50 and 100 ms when its caller does not say", () => {
    expect(DEFAULT_RETRY_INTERVAL_MIN_IN_MS).toBe(50);
    expect(DEFAULT_RETRY_INTERVAL_MAX_IN_MS).toBe(100);
  });

  /*
   * The shortest wait drawn (Math.random() of 0) is the most tries: one at
   * once, then one every 50 ms, so 20 in the second. Timers never fire
   * early, so a busy runner only makes fewer.
   */
  test("a waiter on a lock tries at most 20 times a second", async () => {
    jest.spyOn(Math, "random").mockReturnValue(0);
    const valkey: HeldLockValkey = heldLockValkey();

    await expect(
      Semaphore.lock({
        key: "incident-1",
        namespace: "StateChangeLock",
        acquireTimeout: 1000,
      }),
    ).rejects.toBeInstanceOf(SemaphoreLockTimeoutError);

    expect(valkey.tries).toBeGreaterThan(1);
    expect(valkey.tries).toBeLessThanOrEqual(20);
  });

  test("a waiter on a permit tries at most 20 times a second", async () => {
    jest.spyOn(Math, "random").mockReturnValue(0);
    const valkey: HeldLockValkey = heldLockValkey();

    await expect(
      Semaphore.acquirePermit({
        key: "project-1",
        namespace: "workflow-ai",
        limit: 2,
        acquireTimeout: 1000,
      }),
    ).rejects.toBeInstanceOf(SemaphoreLockTimeoutError);

    expect(valkey.tries).toBeGreaterThan(1);
    expect(valkey.tries).toBeLessThanOrEqual(20);
  });
});
