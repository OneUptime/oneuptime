import { ClickhouseAppInstance } from "../../../Server/Infrastructure/ClickhouseDatabase";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import Redis from "../../../Server/Infrastructure/Redis";
import InfrastructureStatus from "../../../Server/Infrastructure/Status";
import logger from "../../../Server/Utils/Logger";
import DatabaseNotConnectedException from "../../../Types/Exception/DatabaseNotConnectedException";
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
 * InfrastructureStatus.checkStatusWithRetry is the readiness check the App
 * (app, worker and telemetry-writer pods) and the ingress hand to StatusAPI,
 * and the App's per-datastore checks behind /status/database,
 * /status/analytics-database and /status/global-cache. StatusAPI answers
 * non-2xx only when the check throws, so once the retries run out the loop
 * has to give the error back.
 *
 * It used to swallow it: every attempt failed, the loop ended, and the probe
 * answered 200 about three seconds later. Readiness never failed on a
 * datastore outage, and the deep checks reported a dead datastore as up.
 */

type CheckOptions = Parameters<
  typeof InfrastructureStatus.checkStatusWithRetry
>[0];

const POSTGRES_ONLY: CheckOptions = {
  retryCount: 3,
  checkRedisStatus: false,
  checkPostgresStatus: true,
  checkClickhouseStatus: false,
};

const LEVELS: ReadonlyArray<"debug" | "info" | "warn" | "error"> = [
  "debug",
  "info",
  "warn",
  "error",
];

type Level = (typeof LEVELS)[number];

describe("InfrastructureStatus.checkStatusWithRetry", () => {
  let postgres: SpyInstance<() => Promise<boolean>>;
  let redis: SpyInstance<() => Promise<boolean>>;
  let clickhouse: SpyInstance<() => Promise<boolean>>;
  let sleep: SpyInstance<(ms: number) => Promise<void>>;
  let logs: Record<Level, SpyInstance<typeof logger.info>>;

  // What was logged at a level, first argument of each call, in order.
  const linesAt: (level: Level) => Array<unknown> = (
    level: Level,
  ): Array<unknown> => {
    return logs[level].mock.calls.map(
      (call: Parameters<typeof logger.info>): unknown => {
        return call[0];
      },
    );
  };

  beforeEach(() => {
    logs = {} as Record<Level, SpyInstance<typeof logger.info>>;

    for (const level of LEVELS) {
      logs[level] = jest.spyOn(logger, level).mockImplementation(() => {
        return undefined as never;
      });
    }

    postgres = jest
      .spyOn(PostgresAppInstance, "checkConnnectionStatus")
      .mockResolvedValue(true);
    redis = jest.spyOn(Redis, "checkConnnectionStatus").mockResolvedValue(true);
    clickhouse = jest
      .spyOn(ClickhouseAppInstance, "checkConnnectionStatus")
      .mockResolvedValue(true);
    sleep = jest.spyOn(Sleep, "sleep").mockResolvedValue(undefined);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("rejects with the datastore's error once every attempt has failed", async () => {
    postgres.mockResolvedValue(false);

    const result: Promise<void> =
      InfrastructureStatus.checkStatusWithRetry(POSTGRES_ONLY);

    await expect(result).rejects.toBeInstanceOf(DatabaseNotConnectedException);
    await expect(result).rejects.toThrow("Postgres is not connected");
    expect(postgres).toHaveBeenCalledTimes(3);
  });

  test("pauses a second between attempts, but not after the last one", async () => {
    postgres.mockResolvedValue(false);

    await expect(
      InfrastructureStatus.checkStatusWithRetry(POSTGRES_ONLY),
    ).rejects.toThrow();

    // Waiting after the final attempt would only delay the failed probe.
    expect(sleep).toHaveBeenCalledTimes(2);
    expect(sleep).toHaveBeenNthCalledWith(1, 1000);
    expect(sleep).toHaveBeenNthCalledWith(2, 1000);
  });

  test("resolves as soon as an attempt succeeds", async () => {
    postgres.mockResolvedValueOnce(false).mockResolvedValueOnce(true);

    await expect(
      InfrastructureStatus.checkStatusWithRetry(POSTGRES_ONLY),
    ).resolves.toBeUndefined();

    expect(postgres).toHaveBeenCalledTimes(2);
    expect(sleep).toHaveBeenCalledTimes(1);
  });

  test("makes one attempt and no pause when the datastore is up", async () => {
    await expect(
      InfrastructureStatus.checkStatusWithRetry(POSTGRES_ONLY),
    ).resolves.toBeUndefined();

    expect(postgres).toHaveBeenCalledTimes(1);
    expect(sleep).not.toHaveBeenCalled();
  });

  /*
   * The message is the body of the failed probe, the first thing an operator
   * reads. It should name what is still broken, not what was broken on the
   * first attempt.
   */
  test("rejects with the error from the last attempt", async () => {
    redis.mockResolvedValueOnce(false);
    postgres.mockResolvedValue(false);

    await expect(
      InfrastructureStatus.checkStatusWithRetry({
        ...POSTGRES_ONLY,
        checkRedisStatus: true,
      }),
    ).rejects.toThrow("Postgres is not connected");

    expect(redis).toHaveBeenCalledTimes(3);
  });

  /*
   * A loop that never runs would report healthy without checking anything,
   * which is the bug this suite is about, reached a different way.
   */
  test("still makes one attempt when retryCount is below one", async () => {
    postgres.mockResolvedValue(false);

    await expect(
      InfrastructureStatus.checkStatusWithRetry({
        ...POSTGRES_ONLY,
        retryCount: 0,
      }),
    ).rejects.toThrow("Postgres is not connected");

    expect(postgres).toHaveBeenCalledTimes(1);
    expect(sleep).not.toHaveBeenCalled();
  });

  test("checks only the datastores it is asked to", async () => {
    postgres.mockResolvedValue(false);
    redis.mockResolvedValue(false);
    clickhouse.mockResolvedValue(false);

    await expect(
      InfrastructureStatus.checkStatusWithRetry({
        retryCount: 3,
        checkRedisStatus: false,
        checkPostgresStatus: false,
        checkClickhouseStatus: false,
      }),
    ).resolves.toBeUndefined();

    expect(postgres).not.toHaveBeenCalled();
    expect(redis).not.toHaveBeenCalled();
    expect(clickhouse).not.toHaveBeenCalled();
  });

  describe("bounded readiness timeout ceiling (#12028)", () => {
    test("default per-check and total timeout ceilings stay strictly under K8s 5s readinessProbe timeout", () => {
      expect(InfrastructureStatus.DEFAULT_CHECK_TIMEOUT_MS).toBeGreaterThan(0);
      expect(InfrastructureStatus.DEFAULT_CHECK_TIMEOUT_MS).toBeLessThan(5000);
      expect(InfrastructureStatus.DEFAULT_TOTAL_TIMEOUT_MS).toBeGreaterThan(0);
      expect(InfrastructureStatus.DEFAULT_TOTAL_TIMEOUT_MS).toBeLessThan(5000);
    });

    test("times out a hanging Postgres check within the bounded timeout instead of hanging across retries", async () => {
      postgres.mockImplementation(() => {
        return new Promise<boolean>(() => {
          // Simulates a blackholed Postgres TCP connection.
        });
      });

      const startedAt: number = Date.now();

      await expect(
        InfrastructureStatus.checkStatusWithRetry({
          ...POSTGRES_ONLY,
          retryCount: 3,
          checkTimeoutMs: 40,
          totalTimeoutMs: 120,
        }),
      ).rejects.toThrow("Postgres status check timed out.");

      const elapsedMs: number = Date.now() - startedAt;
      expect(elapsedMs).toBeLessThan(500);
      // Should not waste a 1s sleep once remaining time is below retry delay.
      expect(sleep).not.toHaveBeenCalled();
      expect(postgres).toHaveBeenCalledTimes(1);
    });

    test("times out a hanging Valkey check within the bounded timeout", async () => {
      redis.mockImplementation(() => {
        return new Promise<boolean>(() => {
          // Simulates a blackholed Valkey TCP connection.
        });
      });

      await expect(
        InfrastructureStatus.checkReady({
          checkRedisStatus: true,
          checkPostgresStatus: true,
          checkClickhouseStatus: false,
          checkTimeoutMs: 40,
          totalTimeoutMs: 120,
        }),
      ).rejects.toThrow("Valkey status check timed out.");

      expect(redis).toHaveBeenCalledTimes(1);
      expect(postgres).not.toHaveBeenCalled();
    });

    test("checkReady resolves cleanly when datastores respond within the timeout", async () => {
      await expect(
        InfrastructureStatus.checkReady({
          checkRedisStatus: true,
          checkPostgresStatus: true,
          checkClickhouseStatus: false,
          checkTimeoutMs: 500,
          totalTimeoutMs: 1000,
        }),
      ).resolves.toBeUndefined();

      expect(redis).toHaveBeenCalledTimes(1);
      expect(postgres).toHaveBeenCalledTimes(1);
    });
  });

  /*
   * The kubelet probes readiness every ten seconds on every pod and
   * StatusAPI keeps a result for five, so every probe runs this check. A
   * healthy one wrote five lines at info a probe, about 43,000 a day on each
   * pod (#12176). What it says as it goes is at debug now; a datastore that
   * does not answer is still an error, at every attempt.
   */
  describe("what a check logs (#12176)", () => {
    const NOTHING_ABOVE_DEBUG: { info: []; warn: []; error: [] } = {
      info: [],
      warn: [],
      error: [],
    };

    const linesAboveDebug: () => {
      info: Array<unknown>;
      warn: Array<unknown>;
      error: Array<unknown>;
    } = () => {
      return {
        info: linesAt("info"),
        warn: linesAt("warn"),
        error: linesAt("error"),
      };
    };

    // An error logged as itself: its kind and its message.
    const asText: (line: unknown) => unknown = (line: unknown): unknown => {
      return line instanceof DatabaseNotConnectedException
        ? `DatabaseNotConnectedException: ${line.message}`
        : line;
    };

    test("a healthy check of every datastore writes nothing at info, warn or error, and says each step at debug", async () => {
      await expect(
        InfrastructureStatus.checkStatusWithRetry({
          retryCount: 3,
          checkRedisStatus: true,
          checkPostgresStatus: true,
          checkClickhouseStatus: true,
        }),
      ).resolves.toBeUndefined();

      expect(linesAboveDebug()).toEqual(NOTHING_ABOVE_DEBUG);
      expect(linesAt("debug")).toEqual([
        "Checking infrastructure status",
        "Checking Valkey status",
        "Valkey is connected",
        "Checking Postgres status",
        "Postgres is connected",
        "Checking Clickhouse status",
        "Clickhouse is connected",
      ]);
    });

    test.each([
      [
        "the App's readiness: Postgres and Valkey",
        {
          checkRedisStatus: true,
          checkPostgresStatus: true,
          checkClickhouseStatus: false,
        },
      ],
      [
        "Home's liveness and readiness: no datastore",
        {
          checkRedisStatus: false,
          checkPostgresStatus: false,
          checkClickhouseStatus: false,
        },
      ],
      [
        "the App's /status/global-cache: Valkey",
        {
          checkRedisStatus: true,
          checkPostgresStatus: false,
          checkClickhouseStatus: false,
        },
      ],
      [
        "the App's /status/analytics-database: ClickHouse",
        {
          checkRedisStatus: false,
          checkPostgresStatus: false,
          checkClickhouseStatus: true,
        },
      ],
    ])(
      "%s, healthy, writes nothing at info, warn or error",
      async (_check: string, datastores: Omit<CheckOptions, "retryCount">) => {
        await expect(
          InfrastructureStatus.checkStatusWithRetry({
            ...datastores,
            retryCount: 3,
          }),
        ).resolves.toBeUndefined();

        expect(linesAboveDebug()).toEqual(NOTHING_ABOVE_DEBUG);
        expect(linesAt("debug")).toContain("Checking infrastructure status");
      },
    );

    test("checkReady, healthy, writes nothing at info, warn or error", async () => {
      await expect(
        InfrastructureStatus.checkReady({
          checkRedisStatus: true,
          checkPostgresStatus: true,
          checkClickhouseStatus: false,
        }),
      ).resolves.toBeUndefined();

      expect(linesAboveDebug()).toEqual(NOTHING_ABOVE_DEBUG);
    });

    /*
     * The error it throws is its caller's to log. Every caller is a status
     * route, which answers with it, and Response.sendErrorResponse logs it
     * there by its name. Logged here too, a failed probe wrote it twice.
     */
    test("a datastore that does not answer is logged at error at every attempt, by its name, and the error it throws is left to its caller", async () => {
      postgres.mockResolvedValue(false);

      await expect(
        InfrastructureStatus.checkStatusWithRetry(POSTGRES_ONLY),
      ).rejects.toThrow("Postgres is not connected");

      expect(linesAt("error").map(asText)).toEqual([
        "Error checking infrastructure status (attempt 1 of 3)",
        "DatabaseNotConnectedException: Postgres is not connected",
        "Error checking infrastructure status (attempt 2 of 3)",
        "DatabaseNotConnectedException: Postgres is not connected",
        "Error checking infrastructure status (attempt 3 of 3)",
      ]);
      // The error says it; no line at info says it again first.
      expect(linesAt("info")).toEqual([]);
      expect(linesAt("warn")).toEqual([]);
    });

    test.each(["Valkey", "Clickhouse"])(
      "%s not answering is logged at error by its name too",
      async (datastore: string) => {
        (datastore === "Valkey" ? redis : clickhouse).mockResolvedValue(false);

        await expect(
          InfrastructureStatus.checkStatusWithRetry({
            retryCount: 2,
            checkRedisStatus: datastore === "Valkey",
            checkPostgresStatus: false,
            checkClickhouseStatus: datastore === "Clickhouse",
          }),
        ).rejects.toThrow(`${datastore} is not connected`);

        expect(linesAt("error").map(asText)).toEqual([
          "Error checking infrastructure status (attempt 1 of 2)",
          `DatabaseNotConnectedException: ${datastore} is not connected`,
          "Error checking infrastructure status (attempt 2 of 2)",
        ]);
        expect(linesAt("info")).toEqual([]);
      },
    );

    test("an attempt that fails before one that answers is the only error", async () => {
      redis.mockResolvedValueOnce(false);

      await expect(
        InfrastructureStatus.checkStatusWithRetry({
          ...POSTGRES_ONLY,
          checkRedisStatus: true,
        }),
      ).resolves.toBeUndefined();

      expect(linesAt("error").map(asText)).toEqual([
        "Error checking infrastructure status (attempt 1 of 3)",
        "DatabaseNotConnectedException: Valkey is not connected",
      ]);
      expect(linesAt("info")).toEqual([]);
      expect(linesAt("warn")).toEqual([]);
    });

    test("a datastore that hangs is logged at error with its name and the timeout", async () => {
      postgres.mockImplementation(() => {
        return new Promise<boolean>(() => {
          // A blackholed connection: no answer, ever.
        });
      });

      await expect(
        InfrastructureStatus.checkStatusWithRetry({
          ...POSTGRES_ONLY,
          retryCount: 2,
          checkTimeoutMs: 20,
        }),
      ).rejects.toThrow("Postgres status check timed out.");

      expect(linesAt("error").map(asText)).toEqual([
        "Error checking infrastructure status (attempt 1 of 2)",
        "DatabaseNotConnectedException: Postgres status check timed out.",
        "Error checking infrastructure status (attempt 2 of 2)",
      ]);
      expect(linesAt("info")).toEqual([]);
    });

    /*
     * A pause that outlasts the probe's budget (an event loop too busy to
     * wake it on time) ends the retries: the error of the attempt before it
     * is the one thrown, so it is its caller's to log, not logged here too.
     */
    test("an attempt not retried because its pause outlasted the budget is left to its caller to log", async () => {
      postgres.mockResolvedValue(false);
      const startedAt: number = Date.now();

      sleep.mockImplementation(async (): Promise<void> => {
        jest.spyOn(Date, "now").mockReturnValue(startedAt + 60 * 1000);
      });

      await expect(
        InfrastructureStatus.checkStatusWithRetry(POSTGRES_ONLY),
      ).rejects.toThrow("Postgres is not connected");

      expect(postgres).toHaveBeenCalledTimes(1);
      expect(sleep).toHaveBeenCalledTimes(1);
      expect(linesAt("error").map(asText)).toEqual([
        "Error checking infrastructure status (attempt 1 of 3)",
      ]);
    });
  });
});
