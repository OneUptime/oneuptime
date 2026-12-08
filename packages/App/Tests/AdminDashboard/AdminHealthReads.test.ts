import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import InstallationHealthReads, {
  INSTALLATION_HEALTH_PING_DEADLINE_IN_MS,
  INSTALLATION_HEALTH_READ_DEADLINE_IN_MS,
  InstallationHealthDeadlineError,
  withDeadline,
} from "../../API/AdminHealthReads";
import logger from "Common/Server/Utils/Logger";
import {
  InstallationHealthCheck,
  InstallationHealthUncheckedReason,
} from "Common/Types/InstallationHealth/InstallationHealth";
import {
  MESSAGE_WITH_A_SECRET,
  MESSAGE_WITH_A_SECRET_SCRUBBED,
} from "./MessageWithASecret";

/*
 * #12760: every read of /api/admin/health/doctor races a deadline, so a
 * datastore that takes connections but does not answer is named within
 * the 10 seconds `npm run doctor` waits, instead of holding the answer for
 * minutes while the doctor says nothing is wrong. The read is handed a
 * signal that aborts at its deadline, for ClickHouse's queries, which
 * would hold a socket each for up to 58 seconds.
 */

// Promises go on, timers wait for the clock: setImmediate runs once every promise has.
const settle: () => Promise<void> = (): Promise<void> => {
  return new Promise<void>((resolve: () => void) => {
    setImmediate(resolve);
  });
};

// A read that never answers, as a datastore that takes connections and hangs.
const never: <T>() => Promise<T> = <T>(): Promise<T> => {
  return new Promise<T>(() => {
    // Never settles.
  });
};

beforeEach(() => {
  jest.useFakeTimers({
    doNotFake: [
      "performance",
      "hrtime",
      "nextTick",
      "queueMicrotask",
      "setImmediate",
      "clearImmediate",
    ],
  });
  jest.spyOn(logger, "error").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("withDeadline", () => {
  test("a read that answers in time is its answer, its signal never aborts, and no timer is left", async () => {
    const seen: { signal?: AbortSignal } = {};

    const answer: string = await withDeadline<string>({
      what: "ClickHouse's disks",
      deadlineInMs: INSTALLATION_HEALTH_READ_DEADLINE_IN_MS,
      read: async (signal: AbortSignal): Promise<string> => {
        seen.signal = signal;
        return "read";
      },
    });

    expect(answer).toBe("read");
    expect(seen.signal?.aborted).toBe(false);
    expect(jest.getTimerCount()).toBe(0);
  });

  test("a read that does not answer in time is said so with its seconds, and its signal aborts", async () => {
    const seen: { signal?: AbortSignal; error?: unknown } = {};

    const asked: Promise<string | void> = withDeadline<string>({
      what: "ClickHouse's disks",
      deadlineInMs: INSTALLATION_HEALTH_READ_DEADLINE_IN_MS,
      read: (signal: AbortSignal): Promise<string> => {
        seen.signal = signal;
        return never<string>();
      },
    }).catch((error: unknown): void => {
      seen.error = error;
    });

    jest.advanceTimersByTime(INSTALLATION_HEALTH_READ_DEADLINE_IN_MS - 1);
    await settle();
    expect(seen.error).toBeUndefined();
    expect(seen.signal?.aborted).toBe(false);

    jest.advanceTimersByTime(1);
    await asked;

    expect(seen.error).toBeInstanceOf(InstallationHealthDeadlineError);
    expect((seen.error as InstallationHealthDeadlineError).message).toBe(
      "ClickHouse's disks did not answer within 6 seconds.",
    );
    expect((seen.error as InstallationHealthDeadlineError).seconds).toBe(6);
    // The client's request is aborted too, with the same reason.
    expect(seen.signal?.aborted).toBe(true);
    expect(seen.signal?.reason).toBe(seen.error);
  });

  test("a read that fails in time fails with its own error, not the deadline's", async () => {
    await expect(
      withDeadline<string>({
        what: "the queues",
        deadlineInMs: INSTALLATION_HEALTH_READ_DEADLINE_IN_MS,
        read: async (): Promise<string> => {
          throw new Error("Connection is closed.");
        },
      }),
    ).rejects.toThrow("Connection is closed.");
    expect(jest.getTimerCount()).toBe(0);
  });
});

describe("the doctor's reads", () => {
  test("a read past the read deadline answers its fallback, and its check could not run: no answer within 6 seconds", async () => {
    const reads: InstallationHealthReads = new InstallationHealthReads();

    const answer: Promise<Array<string>> = reads.ask<Array<string>>({
      check: InstallationHealthCheck.Queues,
      what: "the queues",
      read: never,
      fallback: [],
    });

    jest.advanceTimersByTime(INSTALLATION_HEALTH_READ_DEADLINE_IN_MS);

    expect(await answer).toEqual([]);
    expect(reads.getUnchecked()).toEqual([
      {
        check: InstallationHealthCheck.Queues,
        reason: InstallationHealthUncheckedReason.TimedOut,
        seconds: 6,
      },
    ]);
  });

  test("a read that fails says why in words, the word after a keyword too, with the secret out (#13393)", async () => {
    const reads: InstallationHealthReads = new InstallationHealthReads();

    const answer: Array<string> = await reads.ask<Array<string>>({
      check: InstallationHealthCheck.Queues,
      what: "the queues",
      read: async (): Promise<Array<string>> => {
        throw new Error(
          `${MESSAGE_WITH_A_SECRET}\n    at readQueues (queues.js:1:2)`,
        );
      },
      fallback: [],
    });

    expect(answer).toEqual([]);
    expect(reads.getUnchecked()).toEqual([
      {
        check: InstallationHealthCheck.Queues,
        reason: InstallationHealthUncheckedReason.Failed,
        error: MESSAGE_WITH_A_SECRET_SCRUBBED,
      },
    ]);
  });

  test("a ping past the ping deadline does not answer, and is kept as slow; one that fails is not", async () => {
    const reads: InstallationHealthReads = new InstallationHealthReads();

    const clickhouse: Promise<boolean> = reads.ping({
      check: InstallationHealthCheck.Clickhouse,
      what: "ClickHouse",
      read: never,
    });
    const valkey: Promise<boolean> = reads.ping({
      check: InstallationHealthCheck.Valkey,
      what: "Valkey",
      read: async (): Promise<boolean> => {
        throw new Error("connect ECONNREFUSED 10.0.0.3:6379");
      },
    });
    const postgres: Promise<boolean> = reads.ping({
      check: InstallationHealthCheck.Postgres,
      what: "PostgreSQL",
      read: async (): Promise<boolean> => {
        return true;
      },
    });

    jest.advanceTimersByTime(INSTALLATION_HEALTH_PING_DEADLINE_IN_MS);

    expect(await clickhouse).toBe(false);
    expect(await valkey).toBe(false);
    expect(await postgres).toBe(true);
    expect(reads.getSlowPings()).toEqual([
      { check: InstallationHealthCheck.Clickhouse, seconds: 3 },
    ]);
    // A ping is no check that could not run: the datastore's finding says it.
    expect(reads.getUnchecked()).toEqual([]);
  });

  test("each ping that failed is kept with its error, a slow one with the deadline's, for its finding to say why (#12767)", async () => {
    const reads: InstallationHealthReads = new InstallationHealthReads();
    const refused: Error = new Error("connect ECONNREFUSED 10.0.0.3:6379");
    const seen: { signal?: AbortSignal } = {};

    const clickhouse: Promise<boolean> = reads.ping({
      check: InstallationHealthCheck.Clickhouse,
      what: "ClickHouse",
      read: (signal: AbortSignal): Promise<boolean> => {
        seen.signal = signal;
        return never<boolean>();
      },
    });
    const valkey: Promise<boolean> = reads.ping({
      check: InstallationHealthCheck.Valkey,
      what: "Valkey",
      read: async (): Promise<boolean> => {
        throw refused;
      },
    });
    const postgres: Promise<boolean> = reads.ping({
      check: InstallationHealthCheck.Postgres,
      what: "PostgreSQL",
      read: async (): Promise<boolean> => {
        return true;
      },
    });

    jest.advanceTimersByTime(INSTALLATION_HEALTH_PING_DEADLINE_IN_MS);
    await Promise.all([clickhouse, valkey, postgres]);

    const failed: ReturnType<typeof reads.getFailedPings> =
      reads.getFailedPings();

    expect(
      failed.map(
        (ping: { check: InstallationHealthCheck }): InstallationHealthCheck => {
          return ping.check;
        },
      ),
    ).toEqual([
      InstallationHealthCheck.Valkey,
      InstallationHealthCheck.Clickhouse,
    ]);
    expect(failed[0]?.error).toBe(refused);
    expect(failed[1]?.error).toBeInstanceOf(InstallationHealthDeadlineError);
    // The ping's query is aborted at its deadline, as ClickHouse's is.
    expect(seen.signal?.aborted).toBe(true);
  });

  test("a fact past the read deadline answers its fallback, and is no check that could not run", async () => {
    const reads: InstallationHealthReads = new InstallationHealthReads();
    const read: { products?: string | null } = {};

    const asked: Promise<void> = reads
      .fact<string | null>({
        what: "the products switched off on this server",
        read: never,
        fallback: null,
      })
      .then((products: string | null): void => {
        read.products = products;
      });

    jest.advanceTimersByTime(INSTALLATION_HEALTH_READ_DEADLINE_IN_MS - 1);
    await settle();
    expect("products" in read).toBe(false);

    jest.advanceTimersByTime(1);
    await asked;

    expect(read.products).toBeNull();
    // Not a check: nothing is kept as one that could not run.
    expect(reads.getUnchecked()).toEqual([]);
  });

  test("the pings and the reads after them answer within the 10 seconds npm run doctor waits", () => {
    expect(
      INSTALLATION_HEALTH_PING_DEADLINE_IN_MS +
        INSTALLATION_HEALTH_READ_DEADLINE_IN_MS,
    ).toBeLessThan(10 * 1000);
  });
});
