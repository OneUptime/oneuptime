import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource, QueryRunner } from "typeorm";
import {
  PostgresAdvisoryLockTimeoutError,
  withPostgresAdvisoryLock,
} from "../../../../Server/Utils/Database/PostgresAdvisoryLock";
import logger from "../../../../Server/Utils/Logger";
import Sleep from "../../../../Types/Sleep";

/*
 * Unit tests for Postgres session advisory lock helper (#12028).
 */

describe("withPostgresAdvisoryLock", () => {
  let warnings: Array<string>;

  beforeEach(() => {
    warnings = [];
    jest.spyOn(logger, "debug").mockImplementation(() => {
      return undefined as never;
    });
    jest.spyOn(logger, "info").mockImplementation(() => {
      return undefined as never;
    });
    jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined as never;
    });
    jest.spyOn(logger, "warn").mockImplementation((msg: unknown) => {
      warnings.push(String(msg));
      return undefined as never;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("acquires session advisory lock on a dedicated QueryRunner, runs fn, unlocks and releases", async () => {
    const events: Array<string> = [];
    const query: ReturnType<typeof jest.fn> = jest.fn(
      async (sql: string, params?: Array<unknown>) => {
        events.push(`query:${sql}:${JSON.stringify(params)}`);
        return [{ pg_advisory_unlock: true }];
      },
    );
    const connect: ReturnType<typeof jest.fn> = jest.fn(async () => {
      events.push("connect");
    });
    const release: ReturnType<typeof jest.fn> = jest.fn(async () => {
      events.push("release");
    });

    const dataSource: DataSource = {
      createQueryRunner: jest.fn(() => {
        events.push("createQueryRunner");
        return { connect, query, release } as unknown as QueryRunner;
      }),
    } as unknown as DataSource;

    const result: string = await withPostgresAdvisoryLock(
      dataSource,
      {
        lockId: "8029466109966647297",
        lockName: "test-lock",
      },
      async () => {
        events.push("work");
        return "done";
      },
    );

    expect(result).toBe("done");
    expect(events).toEqual([
      "createQueryRunner",
      "connect",
      'query:SELECT pg_advisory_lock($1::bigint):["8029466109966647297"]',
      "work",
      'query:SELECT pg_advisory_unlock($1::bigint):["8029466109966647297"]',
      "release",
    ]);
  });

  test("unlocks and releases QueryRunner even when fn throws", async () => {
    const queries: Array<string> = [];
    const release: ReturnType<typeof jest.fn> = jest.fn(async () => {
      return undefined;
    });

    const dataSource: DataSource = {
      createQueryRunner: jest.fn(() => {
        return {
          connect: jest.fn(async () => {
            return undefined;
          }),
          query: jest.fn(async (sql: string) => {
            queries.push(sql);
            return [{ pg_advisory_unlock: true }];
          }),
          release,
        } as unknown as QueryRunner;
      }),
    } as unknown as DataSource;

    await expect(
      withPostgresAdvisoryLock(
        dataSource,
        { lockId: "8029466109966647297", lockName: "test-lock" },
        async () => {
          throw new Error("migration exploded");
        },
      ),
    ).rejects.toThrow("migration exploded");

    expect(queries).toEqual([
      "SELECT pg_advisory_lock($1::bigint)",
      "SELECT pg_advisory_unlock($1::bigint)",
    ]);
    expect(release).toHaveBeenCalledTimes(1);
  });

  test("retries lock acquisition when runtime lock_timeout (55P03) or statement_timeout (57014) fires while another pod holds the lock", async () => {
    jest.spyOn(Sleep, "sleep").mockResolvedValue(undefined);
    let attempts: number = 0;

    const query: ReturnType<typeof jest.fn> = jest.fn(async (sql: string) => {
      if (sql.includes("pg_advisory_lock")) {
        attempts += 1;
        if (attempts === 1) {
          throw Object.assign(
            new Error("canceling statement due to lock timeout"),
            {
              code: "55P03",
            },
          );
        }
        if (attempts === 2) {
          throw Object.assign(
            new Error("canceling statement due to statement timeout"),
            { driverError: { code: "57014" } },
          );
        }
        return [{ pg_advisory_lock: "" }];
      }
      return [{ pg_advisory_unlock: true }];
    });
    const release: ReturnType<typeof jest.fn> = jest.fn(async () => {
      return undefined;
    });

    const dataSource: DataSource = {
      createQueryRunner: jest.fn(() => {
        return {
          connect: jest.fn(async () => {
            return undefined;
          }),
          query,
          release,
        } as unknown as QueryRunner;
      }),
    } as unknown as DataSource;

    const work: ReturnType<typeof jest.fn> = jest.fn(async () => {
      return 42;
    });

    const value: number = await withPostgresAdvisoryLock(
      dataSource,
      {
        lockId: "8029466109966647297",
        lockName: "test-lock",
        acquireTimeoutMs: 10_000,
        retryDelayMs: 10,
      },
      work as () => Promise<number>,
    );

    expect(value).toBe(42);
    expect(attempts).toBe(3);
    expect(work).toHaveBeenCalledTimes(1);
    expect(release).toHaveBeenCalledTimes(1);
  });

  test("times out with PostgresAdvisoryLockTimeoutError when lock query hangs past acquireTimeoutMs without calling unlock", async () => {
    const queries: Array<string> = [];
    const release: ReturnType<typeof jest.fn> = jest.fn(async () => {
      return undefined;
    });

    const dataSource: DataSource = {
      createQueryRunner: jest.fn(() => {
        return {
          connect: jest.fn(async () => {
            return undefined;
          }),
          query: jest.fn((sql: string) => {
            queries.push(sql);
            return new Promise(() => {
              // Simulates a blocked pg_advisory_lock when lock_timeout=0.
            });
          }),
          release,
        } as unknown as QueryRunner;
      }),
    } as unknown as DataSource;

    await expect(
      withPostgresAdvisoryLock(
        dataSource,
        {
          lockId: "8029466109966647297",
          lockName: "hung-lock",
          acquireTimeoutMs: 40,
        },
        async () => {
          return "never";
        },
      ),
    ).rejects.toBeInstanceOf(PostgresAdvisoryLockTimeoutError);

    // Must not attempt unlock since the lock was never acquired.
    expect(queries).toEqual(["SELECT pg_advisory_lock($1::bigint)"]);
    expect(release).toHaveBeenCalledTimes(1);
  });

  test("does not retry non-lock errors and still releases QueryRunner", async () => {
    const release: ReturnType<typeof jest.fn> = jest.fn(async () => {
      return undefined;
    });
    const query: ReturnType<typeof jest.fn> = jest.fn(async () => {
      throw Object.assign(new Error("permission denied"), { code: "42501" });
    });

    const dataSource: DataSource = {
      createQueryRunner: jest.fn(() => {
        return {
          connect: jest.fn(async () => {
            return undefined;
          }),
          query,
          release,
        } as unknown as QueryRunner;
      }),
    } as unknown as DataSource;

    await expect(
      withPostgresAdvisoryLock(
        dataSource,
        { lockId: "8029466109966647297", lockName: "perm-lock" },
        async () => {
          return undefined;
        },
      ),
    ).rejects.toThrow("permission denied");

    expect(query).toHaveBeenCalledTimes(1);
    expect(release).toHaveBeenCalledTimes(1);
  });

  test("warns if pg_advisory_unlock reports the session did not hold the lock", async () => {
    const dataSource: DataSource = {
      createQueryRunner: jest.fn(() => {
        return {
          connect: jest.fn(async () => {
            return undefined;
          }),
          query: jest.fn(async (sql: string) => {
            if (sql.includes("pg_advisory_unlock")) {
              return [{ pg_advisory_unlock: false }];
            }
            return [{ pg_advisory_lock: "" }];
          }),
          release: jest.fn(async () => {
            return undefined;
          }),
        } as unknown as QueryRunner;
      }),
    } as unknown as DataSource;

    await withPostgresAdvisoryLock(
      dataSource,
      { lockId: "8029466109966647297", lockName: "pooled-lock" },
      async () => {
        return undefined;
      },
    );

    expect(
      warnings.some((w: string) => {
        return w.includes("was not held by this session at unlock time");
      }),
    ).toBe(true);
  });

  test("rejects non-integer lock IDs before acquiring a QueryRunner", async () => {
    const createQueryRunner: ReturnType<typeof jest.fn> = jest.fn();
    const dataSource: DataSource = {
      createQueryRunner,
    } as unknown as DataSource;

    await expect(
      withPostgresAdvisoryLock(
        dataSource,
        { lockId: "not-a-64bit-int", lockName: "bad-lock" },
        async () => {
          return undefined;
        },
      ),
    ).rejects.toThrow("Invalid Postgres advisory lock ID");

    expect(createQueryRunner).not.toHaveBeenCalled();
  });
});
