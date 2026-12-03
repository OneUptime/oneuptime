import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource, QueryFailedError, QueryRunner, Repository } from "typeorm";
import WhatsAppLog from "../../../Models/DatabaseModels/WhatsAppLog";
import PostgresAppInstance, {
  PostgresReadReplicaStatus,
} from "../../../Server/Infrastructure/PostgresDatabase";
import DatabaseService from "../../../Server/Services/DatabaseService";
import logger from "../../../Server/Utils/Logger";
import BadDataException from "../../../Types/Exception/BadDataException";
import BadRequestException from "../../../Types/Exception/BadRequestException";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";

/*
 * Read-replica health monitoring, accurate isConnected(), and safe primary
 * failover on replica connectivity / hot-standby recovery errors (#12028).
 */

describe("PostgresDatabase.isConnected", () => {
  afterEach(() => {
    (
      PostgresAppInstance as unknown as { dataSource: DataSource | null }
    ).dataSource = null;
    jest.restoreAllMocks();
  });

  test("returns false when dataSource is null", () => {
    (
      PostgresAppInstance as unknown as { dataSource: DataSource | null }
    ).dataSource = null;

    expect(PostgresAppInstance.isConnected()).toBe(false);
  });

  test("returns false when dataSource exists but isInitialized is false", () => {
    (
      PostgresAppInstance as unknown as { dataSource: DataSource | null }
    ).dataSource = { isInitialized: false } as unknown as DataSource;

    expect(PostgresAppInstance.isConnected()).toBe(false);
  });

  test("returns true only when dataSource.isInitialized is true", () => {
    (
      PostgresAppInstance as unknown as { dataSource: DataSource | null }
    ).dataSource = { isInitialized: true } as unknown as DataSource;

    expect(PostgresAppInstance.isConnected()).toBe(true);
  });
});

describe("PostgresDatabase.checkReadReplicaStatus", () => {
  let warnings: Array<string>;

  beforeEach(() => {
    warnings = [];
    (
      PostgresAppInstance as unknown as { dataSource: DataSource | null }
    ).dataSource = null;
    jest.spyOn(logger, "warn").mockImplementation((msg: unknown) => {
      warnings.push(String(msg));
      return undefined as never;
    });
  });

  afterEach(() => {
    (
      PostgresAppInstance as unknown as { dataSource: DataSource | null }
    ).dataSource = null;
    jest.restoreAllMocks();
  });

  test("returns configured: false, connected: false when no read replica is configured", async () => {
    (
      PostgresAppInstance as unknown as { dataSource: DataSource | null }
    ).dataSource = {
      isInitialized: true,
      driver: { isReplicated: false },
    } as unknown as DataSource;

    const status: PostgresReadReplicaStatus =
      await PostgresAppInstance.checkReadReplicaStatus();

    expect(status.configured).toBe(false);
    expect(status.connected).toBe(false);
    expect(status.error).toBeUndefined();
    expect(status.checkedAt).toBeDefined();
  });

  test("runs SELECT 1 on a slave QueryRunner and releases it when healthy", async () => {
    const query: ReturnType<typeof jest.fn> = jest.fn(async () => {
      return [{ "?column?": 1 }];
    });
    const release: ReturnType<typeof jest.fn> = jest.fn(async () => {
      return undefined;
    });
    const createQueryRunner: ReturnType<typeof jest.fn> = jest.fn(() => {
      return { query, release } as unknown as QueryRunner;
    });

    (
      PostgresAppInstance as unknown as { dataSource: DataSource | null }
    ).dataSource = {
      isInitialized: true,
      driver: { isReplicated: true },
      createQueryRunner,
    } as unknown as DataSource;

    const status: PostgresReadReplicaStatus =
      await PostgresAppInstance.checkReadReplicaStatus();

    expect(status.configured).toBe(true);
    expect(status.connected).toBe(true);
    expect(status.error).toBeUndefined();
    expect(status.checkedAt).toBeDefined();
    expect(createQueryRunner).toHaveBeenCalledWith("slave");
    expect(query).toHaveBeenCalledWith("SELECT 1");
    expect(release).toHaveBeenCalledTimes(1);
  });

  test("reports connected: false with error and still releases runner when SELECT 1 fails", async () => {
    const query: ReturnType<typeof jest.fn> = jest.fn(async () => {
      throw Object.assign(new Error("connect ECONNREFUSED 10.0.0.5:5432"), {
        code: "ECONNREFUSED",
      });
    });
    const release: ReturnType<typeof jest.fn> = jest.fn(async () => {
      return undefined;
    });
    const createQueryRunner: ReturnType<typeof jest.fn> = jest.fn(() => {
      return { query, release } as unknown as QueryRunner;
    });

    (
      PostgresAppInstance as unknown as { dataSource: DataSource | null }
    ).dataSource = {
      isInitialized: true,
      driver: { isReplicated: true },
      createQueryRunner,
    } as unknown as DataSource;

    const status: PostgresReadReplicaStatus =
      await PostgresAppInstance.checkReadReplicaStatus();

    expect(status.configured).toBe(true);
    expect(status.connected).toBe(false);
    expect(status.error).toContain("ECONNREFUSED");
    expect(status.checkedAt).toBeDefined();
    expect(release).toHaveBeenCalledTimes(1);
    expect(
      warnings.some((w: string) => {
        return w.includes("ECONNREFUSED");
      }),
    ).toBe(true);
  });

  test("handles createQueryRunner throwing without crashing", async () => {
    (
      PostgresAppInstance as unknown as { dataSource: DataSource | null }
    ).dataSource = {
      isInitialized: true,
      driver: { isReplicated: true },
      createQueryRunner: jest.fn(() => {
        throw new Error("no replica pool available");
      }),
    } as unknown as DataSource;

    const status: PostgresReadReplicaStatus =
      await PostgresAppInstance.checkReadReplicaStatus();

    expect(status.configured).toBe(true);
    expect(status.connected).toBe(false);
    expect(status.error).toBe("no replica pool available");
  });
});

describe("PostgresDatabase.isReadReplicaFailoverError", () => {
  test.each([
    [
      "40001 hot-standby recovery conflict",
      Object.assign(
        new Error("canceling statement due to conflict with recovery"),
        { code: "40001" },
      ),
    ],
    [
      "57P01 admin shutdown",
      Object.assign(
        new Error("terminating connection due to administrator command"),
        { code: "57P01" },
      ),
    ],
    [
      "57P02 crash shutdown",
      Object.assign(new Error("crash shutdown"), { code: "57P02" }),
    ],
    [
      "57P03 cannot connect now",
      Object.assign(new Error("the database system is starting up"), {
        code: "57P03",
      }),
    ],
    [
      "08006 connection failure",
      Object.assign(new Error("connection failure"), { code: "08006" }),
    ],
    [
      "ECONNREFUSED",
      Object.assign(new Error("connect ECONNREFUSED"), {
        code: "ECONNREFUSED",
      }),
    ],
    [
      "ETIMEDOUT",
      Object.assign(new Error("connect ETIMEDOUT"), { code: "ETIMEDOUT" }),
    ],
    [
      "ENOTFOUND",
      Object.assign(new Error("getaddrinfo ENOTFOUND replica"), {
        code: "ENOTFOUND",
      }),
    ],
    [
      "QueryFailedError wrapping 40001",
      new QueryFailedError(
        'SELECT "_id" FROM "Monitor"',
        [],
        Object.assign(
          new Error("canceling statement due to conflict with recovery"),
          { code: "40001" },
        ),
      ),
    ],
    [
      "Connection terminated unexpectedly",
      new Error("Connection terminated unexpectedly"),
    ],
    [
      "pg-pool connect timeout",
      new Error("timeout exceeded when trying to connect"),
    ],
  ])("returns true for %s", (_label: string, error: unknown) => {
    expect(PostgresAppInstance.isReadReplicaFailoverError(error)).toBe(true);
  });

  test.each([
    ["BadDataException", new BadDataException("Invalid input.")],
    ["BadRequestException", new BadRequestException("Bad request.")],
    [
      "SQL syntax error 42601",
      new QueryFailedError(
        "SELECT FROM",
        [],
        Object.assign(new Error('syntax error at or near "FROM"'), {
          code: "42601",
        }),
      ),
    ],
    [
      "undefined column 42703",
      Object.assign(new Error('column "bogus" does not exist'), {
        code: "42703",
      }),
    ],
    [
      "invalid uuid 22P02",
      Object.assign(new Error("invalid input syntax for type uuid"), {
        code: "22P02",
      }),
    ],
    [
      "unique violation 23505",
      Object.assign(
        new Error("duplicate key value violates unique constraint"),
        {
          code: "23505",
        },
      ),
    ],
    ["generic application error", new Error("unexpected application bug")],
    ["null", null],
    ["undefined", undefined],
  ])("returns false for %s", (_label: string, error: unknown) => {
    expect(PostgresAppInstance.isReadReplicaFailoverError(error)).toBe(false);
  });
});

describe("DatabaseService.withReadRepository safe primary failover", () => {
  let warnings: Array<string>;

  beforeEach(() => {
    warnings = [];
    PostgresAppInstance.resetReadReplicaFallbackStats();
    jest.spyOn(logger, "warn").mockImplementation((msg: unknown) => {
      warnings.push(String(msg));
      return undefined as never;
    });
  });

  afterEach(() => {
    PostgresAppInstance.resetReadReplicaFallbackStats();
    jest.restoreAllMocks();
  });

  function setupFailoverHarness(options: {
    slaveError?: unknown;
    throwOnCreateRunner?: unknown;
    primaryFindResult?: Array<WhatsAppLog>;
    primaryCountResult?: number;
  }): {
    primaryFind: ReturnType<typeof jest.fn>;
    primaryCount: ReturnType<typeof jest.fn>;
    slaveFind: ReturnType<typeof jest.fn>;
    slaveCount: ReturnType<typeof jest.fn>;
    release: ReturnType<typeof jest.fn>;
    createQueryRunner: ReturnType<typeof jest.fn>;
  } {
    const primaryFind: ReturnType<typeof jest.fn> = jest.fn(async () => {
      return options.primaryFindResult ?? [];
    });
    const primaryCount: ReturnType<typeof jest.fn> = jest.fn(async () => {
      return options.primaryCountResult ?? 0;
    });
    const slaveFind: ReturnType<typeof jest.fn> = jest.fn(async () => {
      if (options.slaveError) {
        throw options.slaveError;
      }
      return [];
    });
    const slaveCount: ReturnType<typeof jest.fn> = jest.fn(async () => {
      if (options.slaveError) {
        throw options.slaveError;
      }
      return 0;
    });

    const primaryRepo: Record<string, unknown> = {
      find: primaryFind,
      count: primaryCount,
      metadata: {
        findRelationWithPropertyPath: () => {
          return undefined;
        },
      },
    };
    const slaveRepo: Record<string, unknown> = {
      find: slaveFind,
      count: slaveCount,
      metadata: {
        findRelationWithPropertyPath: () => {
          return undefined;
        },
      },
    };

    const release: ReturnType<typeof jest.fn> = jest.fn(async () => {
      return undefined;
    });

    /*
     * The replica is asked how far behind it is before it serves a read
     * (ReadReplicaRouting.isCaughtUp, #12186): this one is caught up.
     */
    const lagQuery: ReturnType<typeof jest.fn> = jest.fn(async () => {
      return [{ lagInMs: 0 }];
    });

    const createQueryRunner: ReturnType<typeof jest.fn> = jest.fn(() => {
      if (options.throwOnCreateRunner) {
        throw options.throwOnCreateRunner;
      }
      return {
        manager: {
          getRepository: () => {
            return slaveRepo as unknown as Repository<WhatsAppLog>;
          },
        },
        query: lagQuery,
        release,
      } as unknown as QueryRunner;
    });

    const fakeDataSource: DataSource = {
      isInitialized: true,
      driver: { isReplicated: true },
      getRepository: () => {
        return primaryRepo as unknown as Repository<WhatsAppLog>;
      },
      createQueryRunner,
    } as unknown as DataSource;

    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue(fakeDataSource);
    jest.spyOn(PostgresAppInstance, "hasReadReplica").mockReturnValue(true);

    return {
      primaryFind,
      primaryCount,
      slaveFind,
      slaveCount,
      release,
      createQueryRunner,
    };
  }

  test("falls back to primary, releases slave runner, logs warning, and tracks fallback stats on 40001 recovery conflict", async () => {
    const row: WhatsAppLog = new WhatsAppLog();
    row._id = ObjectID.generate().toString();

    const recoveryConflict: QueryFailedError = new QueryFailedError(
      'SELECT "_id" FROM "WhatsAppLog"',
      [],
      Object.assign(
        new Error("canceling statement due to conflict with recovery"),
        { code: "40001" },
      ),
    );

    const mocks: ReturnType<typeof setupFailoverHarness> = setupFailoverHarness(
      {
        slaveError: recoveryConflict,
        primaryFindResult: [row],
      },
    );

    const service: DatabaseService<WhatsAppLog> =
      new DatabaseService<WhatsAppLog>(WhatsAppLog);

    const items: Array<WhatsAppLog> = await service.findBy({
      query: {},
      limit: 10,
      skip: 0,
      select: { _id: true },
      props: { isRoot: true },
      useReadReplica: true,
    });

    expect(items).toHaveLength(1);
    expect(items[0]!._id).toBe(row._id);
    expect(mocks.slaveFind).toHaveBeenCalledTimes(1);
    expect(mocks.release).toHaveBeenCalledTimes(1);
    expect(mocks.primaryFind).toHaveBeenCalledTimes(1);

    const stats: ReturnType<
      typeof PostgresAppInstance.getReadReplicaFallbackStats
    > = PostgresAppInstance.getReadReplicaFallbackStats();
    expect(stats.fallbackCount).toBe(1);
    expect(stats.lastError).toContain("conflict with recovery");
    expect(stats.lastFallbackAt).not.toBeNull();
    expect(
      warnings.some((w: string) => {
        return w.includes("falling back to primary");
      }),
    ).toBe(true);
  });

  test("falls back to primary when replica disconnects with ECONNREFUSED or connection terminated", async () => {
    const mocks: ReturnType<typeof setupFailoverHarness> = setupFailoverHarness(
      {
        slaveError: Object.assign(
          new Error("connect ECONNREFUSED 10.0.0.2:5432"),
          { code: "ECONNREFUSED" },
        ),
        primaryCountResult: 17,
      },
    );

    const service: DatabaseService<WhatsAppLog> =
      new DatabaseService<WhatsAppLog>(WhatsAppLog);

    const count: PositiveNumber = await service.countBy({
      query: {},
      props: { isRoot: true },
      useReadReplica: true,
    });

    expect(count.toNumber()).toBe(17);
    expect(mocks.slaveCount).toHaveBeenCalledTimes(1);
    expect(mocks.release).toHaveBeenCalledTimes(1);
    expect(mocks.primaryCount).toHaveBeenCalledTimes(1);
    expect(
      PostgresAppInstance.getReadReplicaFallbackStats().fallbackCount,
    ).toBe(1);
  });

  test("falls back to primary when createQueryRunner('slave') itself fails with ETIMEDOUT", async () => {
    const mocks: ReturnType<typeof setupFailoverHarness> = setupFailoverHarness(
      {
        throwOnCreateRunner: Object.assign(new Error("connect ETIMEDOUT"), {
          code: "ETIMEDOUT",
        }),
        primaryCountResult: 5,
      },
    );

    const service: DatabaseService<WhatsAppLog> =
      new DatabaseService<WhatsAppLog>(WhatsAppLog);

    const count: PositiveNumber = await service.countBy({
      query: {},
      props: { isRoot: true },
      useReadReplica: true,
    });

    expect(count.toNumber()).toBe(5);
    expect(mocks.release).not.toHaveBeenCalled();
    expect(mocks.primaryCount).toHaveBeenCalledTimes(1);
    expect(
      PostgresAppInstance.getReadReplicaFallbackStats().fallbackCount,
    ).toBe(1);
  });

  test("does NOT swallow or retry caller logic errors (BadDataException) on primary", async () => {
    const mocks: ReturnType<typeof setupFailoverHarness> = setupFailoverHarness(
      {
        slaveError: new BadDataException("Invalid filter value."),
        primaryFindResult: [],
      },
    );

    const service: DatabaseService<WhatsAppLog> =
      new DatabaseService<WhatsAppLog>(WhatsAppLog);

    await expect(
      service.findBy({
        query: {},
        limit: 10,
        skip: 0,
        select: { _id: true },
        props: { isRoot: true },
        useReadReplica: true,
      }),
    ).rejects.toBeInstanceOf(BadDataException);

    expect(mocks.release).toHaveBeenCalledTimes(1);
    expect(mocks.primaryFind).not.toHaveBeenCalled();
    expect(
      PostgresAppInstance.getReadReplicaFallbackStats().fallbackCount,
    ).toBe(0);
  });

  test("does NOT swallow or retry SQL syntax errors (42601) on primary", async () => {
    const syntaxError: QueryFailedError = new QueryFailedError(
      "SELECT * FROM broken",
      [],
      Object.assign(new Error('syntax error at or near "broken"'), {
        code: "42601",
      }),
    );

    const mocks: ReturnType<typeof setupFailoverHarness> = setupFailoverHarness(
      {
        slaveError: syntaxError,
        primaryFindResult: [],
      },
    );

    const service: DatabaseService<WhatsAppLog> =
      new DatabaseService<WhatsAppLog>(WhatsAppLog);

    await expect(
      service.findBy({
        query: {},
        limit: 10,
        skip: 0,
        select: { _id: true },
        props: { isRoot: true },
        useReadReplica: true,
      }),
    ).rejects.toThrow('syntax error at or near "broken"');

    expect(mocks.release).toHaveBeenCalledTimes(1);
    expect(mocks.primaryFind).not.toHaveBeenCalled();
    expect(
      PostgresAppInstance.getReadReplicaFallbackStats().fallbackCount,
    ).toBe(0);
  });
});
