import DatastoreWait, {
  BOOT_RETRY_DELAYS_SECONDS,
  BOOT_TRANSIENT_WARN_ROUNDS,
  BOOT_TRANSIENT_WARN_WINDOW_MS,
  Datastore,
  DatastoreWaitStatus,
} from "../../../Server/Infrastructure/DatastoreWait";
import GracefulShutdown from "../../../Server/Utils/GracefulShutdown";
import logger from "../../../Server/Utils/Logger";
import Sleep from "../../../Types/Sleep";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * #12920: while the App starts, it waits for PostgreSQL, Valkey and
 * ClickHouse until they answer - one ERROR line a round that says which,
 * where, why and what to check - instead of giving up after about 15 seconds
 * and exiting into a crash loop. Everywhere else connect() keeps its three
 * retries five seconds apart, and says why each failed.
 */

function refused(): Error {
  return Object.assign(new Error("connect ECONNREFUSED 10.0.0.9:8123"), {
    code: "ECONNREFUSED",
  });
}

function wrongPassword(): Error {
  return new Error(
    "WRONGPASS invalid username-password pair or user is disabled.",
  );
}

// An attempt that fails `failures` times with `error`, then answers "ok".
function failing(
  failures: number,
  error: () => unknown,
): { attempt: () => Promise<string>; calls: () => number } {
  let calls: number = 0;

  return {
    attempt: async (): Promise<string> => {
      calls++;

      if (calls <= failures) {
        throw error();
      }

      return "ok";
    },
    calls: () => {
      return calls;
    },
  };
}

describe("DatastoreWait.connect", () => {
  let sleep: SpyInstance<(ms: number) => Promise<void>>;
  let errors: Array<string>;
  let warnings: Array<string>;
  let infos: Array<string>;

  beforeEach(() => {
    DatastoreWait.reset();
    errors = [];
    warnings = [];
    infos = [];

    jest.spyOn(logger, "debug").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "error").mockImplementation((message: unknown) => {
      errors.push(String(message));
    });
    jest.spyOn(logger, "warn").mockImplementation((message: unknown) => {
      warnings.push(String(message));
    });
    jest.spyOn(logger, "info").mockImplementation((message: unknown) => {
      infos.push(String(message));
    });
    sleep = jest.spyOn(Sleep, "sleep").mockResolvedValue(undefined);
  });

  afterEach(() => {
    DatastoreWait.reset();
    jest.restoreAllMocks();
  });

  describe("outside the boot wait: three more rounds, five seconds apart, as connect() always made", () => {
    test("gives up after four failed rounds, says why each failed, and throws the last error", async () => {
      const attempt: ReturnType<typeof failing> = failing(10, refused);

      await expect(
        DatastoreWait.connect({
          datastore: Datastore.Postgres,
          target: "postgres:5432",
          attempt: attempt.attempt,
        }),
      ).rejects.toThrow("ECONNREFUSED");

      expect(attempt.calls()).toBe(4);
      expect(sleep.mock.calls).toEqual([[5000], [5000], [5000]]);
      expect(warnings).toEqual([
        "Could not connect to PostgreSQL at postgres:5432: connection refused (ECONNREFUSED). Trying again in 5 s.",
        "Could not connect to PostgreSQL at postgres:5432: connection refused (ECONNREFUSED). Trying again in 5 s.",
        "Could not connect to PostgreSQL at postgres:5432: connection refused (ECONNREFUSED). Trying again in 5 s.",
      ]);
      expect(errors).toEqual([
        "Could not connect to PostgreSQL at postgres:5432: connection refused (ECONNREFUSED). Check that PostgreSQL is running, and DATABASE_HOST and DATABASE_PORT in config.env (Helm: externalPostgres.host and externalPostgres.port).",
      ]);
    });

    test("connects on a later round, and says after how long", async () => {
      const attempt: ReturnType<typeof failing> = failing(2, refused);

      await expect(
        DatastoreWait.connect({
          datastore: Datastore.ClickHouse,
          target: "clickhouse:8123",
          attempt: attempt.attempt,
        }),
      ).resolves.toBe("ok");

      expect(attempt.calls()).toBe(3);
      expect(infos).toEqual([
        expect.stringMatching(
          /^Connected to ClickHouse at clickhouse:8123 after \d+ s\.$/,
        ),
      ]);
    });

    test("a datastore the boot wait does not wait for is given up on, even while the App starts", async () => {
      DatastoreWait.waitAtBoot({
        datastores: [Datastore.Postgres, Datastore.Valkey],
        env: {},
      });

      const attempt: ReturnType<typeof failing> = failing(10, refused);

      await expect(
        DatastoreWait.connect({
          datastore: Datastore.ClickHouse,
          target: "clickhouse:8123",
          attempt: attempt.attempt,
        }),
      ).rejects.toThrow("ECONNREFUSED");

      expect(attempt.calls()).toBe(4);
    });
  });

  describe("while the App starts (DatastoreWait.waitAtBoot)", () => {
    beforeEach(() => {
      DatastoreWait.waitAtBoot({
        datastores: [
          Datastore.Postgres,
          Datastore.Valkey,
          Datastore.ClickHouse,
        ],
        env: {},
      });
    });

    test("waits until it answers, 5, 10, 20 and then every 30 seconds, one ERROR line a round", async () => {
      const attempt: ReturnType<typeof failing> = failing(6, wrongPassword);

      await expect(
        DatastoreWait.connect({
          datastore: Datastore.Valkey,
          target: "valkey:6379",
          attempt: attempt.attempt,
        }),
      ).resolves.toBe("ok");

      expect(attempt.calls()).toBe(7);
      expect(sleep.mock.calls).toEqual([
        [5000],
        [10000],
        [20000],
        [30000],
        [30000],
        [30000],
      ]);
      expect(BOOT_RETRY_DELAYS_SECONDS).toEqual([5, 10, 20, 30]);
      expect(errors).toHaveLength(6);
      expect(errors[0]).toBe(
        "Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 5 s.",
      );
      expect(errors[2]).toMatch(/ Trying again in 20 s\.$/);
      expect(warnings).toEqual([]);
    });

    test("logs transient startup waits at WARN during the initial grace window, then escalates to ERROR", async () => {
      let now: number = Date.now();
      jest.spyOn(Date, "now").mockImplementation(() => {
        return now;
      });
      sleep.mockImplementation(async (ms: number) => {
        now += ms;
      });

      const attempt: ReturnType<typeof failing> = failing(5, refused);

      await expect(
        DatastoreWait.connect({
          datastore: Datastore.ClickHouse,
          target: "clickhouse:8123",
          attempt: attempt.attempt,
        }),
      ).resolves.toBe("ok");

      expect(BOOT_TRANSIENT_WARN_ROUNDS).toBe(3);
      expect(BOOT_TRANSIENT_WARN_WINDOW_MS).toBe(60_000);
      expect(attempt.calls()).toBe(6);
      // Rounds 1-3 (t=0s, 5s, 15s) stay at WARN with the doctor-parseable line.
      expect(warnings).toHaveLength(3);
      expect(warnings[0]).toBe(
        "Waiting for ClickHouse at clickhouse:8123: connection refused (ECONNREFUSED). Check that ClickHouse is running, and CLICKHOUSE_HOST and CLICKHOUSE_PORT in config.env (Helm: externalClickhouse.host and externalClickhouse.port). Trying again in 5 s.",
      );
      expect(warnings[1]).toMatch(/ Trying again in 10 s\.$/);
      expect(warnings[2]).toMatch(/ Trying again in 20 s\.$/);
      // Rounds 4-5 escalate to ERROR once past BOOT_TRANSIENT_WARN_ROUNDS.
      expect(errors).toHaveLength(2);
      expect(errors[0]).toMatch(
        /^Waiting for ClickHouse at clickhouse:8123: connection refused \(ECONNREFUSED\)\..* Trying again in 30 s\.$/,
      );
    });

    test("escalates a transient startup wait to ERROR immediately if the grace time window has elapsed", async () => {
      let now: number = Date.now();
      jest.spyOn(Date, "now").mockImplementation(() => {
        return now;
      });

      let calls: number = 0;

      await expect(
        DatastoreWait.connect({
          datastore: Datastore.Valkey,
          target: "valkey:6379",
          attempt: async (): Promise<string> => {
            calls++;
            if (calls === 1) {
              // Simulate a single hung attempt exceeding the 60s grace window.
              now += BOOT_TRANSIENT_WARN_WINDOW_MS;
              throw Object.assign(new Error("connect ETIMEDOUT"), {
                code: "ETIMEDOUT",
              });
            }
            return "ok";
          },
        }),
      ).resolves.toBe("ok");

      expect(warnings).toEqual([]);
      expect(errors).toHaveLength(1);
      expect(errors[0]).toMatch(
        /^Waiting for Valkey at valkey:6379: connection timed out \(ETIMEDOUT\)\./,
      );
    });

    test("says what it waits for, and why, while it waits; nothing once connected", async () => {
      let release: () => void = () => {
        return undefined;
      };
      sleep.mockImplementation(() => {
        return new Promise<void>((resolve: () => void) => {
          release = resolve;
        });
      });

      const attempt: ReturnType<typeof failing> = failing(1, refused);
      const connecting: Promise<string> = DatastoreWait.connect({
        datastore: Datastore.ClickHouse,
        target: "clickhouse:8123",
        attempt: attempt.attempt,
      });

      for (let tick: number = 0; tick < 10; tick++) {
        await Promise.resolve();
      }

      const waiting: DatastoreWaitStatus | null = DatastoreWait.getWaitingFor();

      expect(waiting).toEqual({
        datastore: Datastore.ClickHouse,
        name: "ClickHouse",
        target: "clickhouse:8123",
        reason: "connection refused",
        since: expect.any(Date),
      });

      release();
      await expect(connecting).resolves.toBe("ok");
      expect(DatastoreWait.getWaitingFor()).toBeNull();
    });

    // #13078: a round that failed is over once the next one is under way.
    test("says it connects while a round is under way, not why the round before it failed", async () => {
      let rounds: number = 0;

      void DatastoreWait.connect({
        datastore: Datastore.Postgres,
        target: "postgres:5432",
        attempt: (): Promise<string> => {
          rounds++;

          // Then PostgreSQL answers, and what follows the connect takes its time.
          return rounds === 1
            ? Promise.reject(refused())
            : new Promise<string>(() => {});
        },
      });

      for (let tick: number = 0; tick < 20 && rounds < 2; tick++) {
        await Promise.resolve();
      }

      expect(rounds).toBe(2);
      expect(DatastoreWait.getWaitingFor()).toEqual({
        datastore: Datastore.Postgres,
        name: "PostgreSQL",
        target: "postgres:5432",
        reason: "connecting",
        since: expect.any(Date),
      });
    });

    test("a failure waiting cannot help - a failed migration, a bug - still ends the boot after three retries", async () => {
      const attempt: ReturnType<typeof failing> = failing(10, () => {
        return Object.assign(new Error('relation "Monitor" does not exist'), {
          code: "42P01",
        });
      });

      await expect(
        DatastoreWait.connect({
          datastore: Datastore.Postgres,
          target: "postgres:5432",
          attempt: attempt.attempt,
        }),
      ).rejects.toThrow("does not exist");

      expect(attempt.calls()).toBe(4);
      expect(errors[0]).toBe(
        'Waiting for PostgreSQL at postgres:5432: unexpected error: relation "Monitor" does not exist. Trying again in 5 s.',
      );
      expect(errors[errors.length - 1]).toBe(
        'Could not connect to PostgreSQL at postgres:5432: unexpected error: relation "Monitor" does not exist.',
      );
    });

    test("an error the caller calls fatal ends the wait at once", async () => {
      class LockTimeout extends Error {}
      const attempt: ReturnType<typeof failing> = failing(10, () => {
        return new LockTimeout("could not get the migration locks");
      });

      await expect(
        DatastoreWait.connect({
          datastore: Datastore.Postgres,
          target: "postgres:5432",
          attempt: attempt.attempt,
          isFatal: (error: unknown) => {
            return error instanceof LockTimeout;
          },
        }),
      ).rejects.toBeInstanceOf(LockTimeout);

      expect(attempt.calls()).toBe(1);
      expect(sleep).not.toHaveBeenCalled();
    });

    test("DATASTORE_BOOT_WAIT_TIMEOUT_MS caps the wait", async () => {
      DatastoreWait.waitAtBoot({
        datastores: [Datastore.ClickHouse],
        env: { DATASTORE_BOOT_WAIT_TIMEOUT_MS: "60000" },
      });

      let now: number = Date.now();
      jest.spyOn(Date, "now").mockImplementation(() => {
        return now;
      });
      sleep.mockImplementation(async (ms: number) => {
        now += ms;
      });

      const attempt: ReturnType<typeof failing> = failing(100, refused);

      await expect(
        DatastoreWait.connect({
          datastore: Datastore.ClickHouse,
          target: "clickhouse:8123",
          attempt: attempt.attempt,
        }),
      ).rejects.toThrow("ECONNREFUSED");

      // Rounds at 0, 5, 15, 35 and 65 s: the last is past the minute.
      expect(attempt.calls()).toBe(5);
      expect(errors[errors.length - 1]).toBe(
        "Gave up waiting for ClickHouse at clickhouse:8123 after 1 min 5 s (DATASTORE_BOOT_WAIT_TIMEOUT_MS): connection refused (ECONNREFUSED). Check that ClickHouse is running, and CLICKHOUSE_HOST and CLICKHOUSE_PORT in config.env (Helm: externalClickhouse.host and externalClickhouse.port).",
      );
    });

    test("a DATASTORE_BOOT_WAIT_TIMEOUT_MS that is no number is said, and ignored", () => {
      DatastoreWait.waitAtBoot({
        datastores: [Datastore.ClickHouse],
        env: { DATASTORE_BOOT_WAIT_TIMEOUT_MS: "5m" },
      });

      expect(warnings).toEqual([
        'DATASTORE_BOOT_WAIT_TIMEOUT_MS="5m" is not a number of milliseconds above 0: waiting for the datastores for as long as they take.',
      ]);
    });

    test("a wake-up ends the pause early, and is stopped listening to after it", async () => {
      sleep.mockImplementation(() => {
        // Never settles: the wait stays in its pause.
        return new Promise<void>(() => {});
      });

      const stopped: Array<boolean> = [];
      const attempt: ReturnType<typeof failing> = failing(1, refused);

      await expect(
        DatastoreWait.connect({
          datastore: Datastore.Valkey,
          target: "valkey:6379",
          attempt: attempt.attempt,
          onWakeUp: (wakeUp: () => void) => {
            setTimeout(wakeUp, 0);
            return () => {
              stopped.push(true);
            };
          },
        }),
      ).resolves.toBe("ok");

      expect(attempt.calls()).toBe(2);
      expect(stopped).toEqual([true]);
    });

    test("once a graceful shutdown begins, no further round is started", async () => {
      jest.spyOn(GracefulShutdown, "isInProgress").mockReturnValue(true);

      const attempt: ReturnType<typeof failing> = failing(10, refused);
      let settled: boolean = false;

      void DatastoreWait.connect({
        datastore: Datastore.ClickHouse,
        target: "clickhouse:8123",
        attempt: attempt.attempt,
      }).finally(() => {
        settled = true;
      });

      for (let tick: number = 0; tick < 20; tick++) {
        await Promise.resolve();
      }

      expect(attempt.calls()).toBe(1);
      expect(settled).toBe(false);
      expect(infos).toEqual([
        "Stopped waiting for ClickHouse at clickhouse:8123: shutting down.",
      ]);
    });

    test("after the App has started, connect() gives up as it always did", async () => {
      DatastoreWait.stopWaitingAtBoot();

      const attempt: ReturnType<typeof failing> = failing(10, refused);

      await expect(
        DatastoreWait.connect({
          datastore: Datastore.Postgres,
          target: "postgres:5432",
          attempt: attempt.attempt,
        }),
      ).rejects.toThrow("ECONNREFUSED");

      expect(attempt.calls()).toBe(4);
    });
  });

  /*
   * #12925: ClickhouseReconnect tries a pool one round at a time, every 10
   * seconds, and says why itself, once.
   */
  test("once: one round, and its error as it came, with nothing logged and no wait", async () => {
    const attempt: ReturnType<typeof failing> = failing(1, refused);

    await expect(
      DatastoreWait.connect({
        datastore: Datastore.ClickHouse,
        target: "clickhouse:8123",
        attempt: attempt.attempt,
        once: true,
      }),
    ).rejects.toThrow("ECONNREFUSED");

    expect(attempt.calls()).toBe(1);
    expect(sleep).not.toHaveBeenCalled();
    expect(errors).toEqual([]);
    expect(warnings).toEqual([]);
    expect(DatastoreWait.getWaitingFor()).toBeNull();

    await expect(
      DatastoreWait.connect({
        datastore: Datastore.ClickHouse,
        target: "clickhouse:8123",
        attempt: attempt.attempt,
        once: true,
      }),
    ).resolves.toBe("ok");
    expect(infos).toEqual([]);
  });

  test("describeDuration", () => {
    expect(DatastoreWait.describeDuration(4_400)).toBe("4 s");
    expect(DatastoreWait.describeDuration(65_000)).toBe("1 min 5 s");
    expect(DatastoreWait.describeDuration(120_000)).toBe("2 min");
  });
});
