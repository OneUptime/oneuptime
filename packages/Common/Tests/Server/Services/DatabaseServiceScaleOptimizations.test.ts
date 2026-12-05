import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource, QueryRunner, Repository } from "typeorm";
import EmailVerificationToken from "../../../Models/DatabaseModels/EmailVerificationToken";
import File from "../../../Models/DatabaseModels/File";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import User from "../../../Models/DatabaseModels/User";
import WhatsAppLog from "../../../Models/DatabaseModels/WhatsAppLog";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import ReadReplicaRouting from "../../../Server/Infrastructure/Postgres/ReadReplicaRouting";
import DatabaseService from "../../../Server/Services/DatabaseService";
import { AggregateRow } from "../../../Server/Types/Database/AggregateBy";
import OlderRowsPurge from "../../../Server/Utils/Retention/OlderRowsPurge";
import SoftDeletedRowsPurge from "../../../Server/Utils/Retention/SoftDeletedRowsPurge";
import Email from "../../../Types/Email";
import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";

/*
 * Unit tests for #11747 DatabaseService scale optimizations:
 *
 *  1. Read-replica routing (`useReadReplica: true`) across findBy, findOneBy,
 *     findOneById, countBy, and aggregateBy — routes via a "slave" QueryRunner
 *     and always releases it when a replica is configured, and falls back
 *     cleanly to the primary repository otherwise.
 *  2. checkForUniqueValues skips pre-INSERT `SELECT COUNT(*)` full-table scans
 *     for auto-generated random-suffixed @SlugifyColumn columns while keeping
 *     uniqueness checks intact for user-supplied unique columns (e.g. User.email,
 *     ShortLink.shortId).
 *  3. hardDeleteBy omits the default `ORDER BY "createdAt" DESC, "_id" ASC`
 *     when `skip === 0` or `unordered: true`, and OlderRowsPurge /
 *     SoftDeletedRowsPurge pass `unordered: true`.
 */

afterEach(() => {
  jest.restoreAllMocks();
});

describe("DatabaseService read-replica routing (useReadReplica)", () => {
  function setupMockReplica(options: {
    hasReplica: boolean;
    findResult?: Array<unknown>;
    countResult?: number;
    rawResult?: Array<Record<string, unknown>>;
    throwOnQuery?: Error;
    /*
     * What the replica answers to how far behind it is (#12186's
     * ReadReplicaRouting.LAG_QUERY, on the slave runner before the read):
     * caught up unless a test says otherwise.
     */
    lagRows?: Array<Record<string, unknown>>;
    throwOnLagQuery?: Error;
  }): {
    primaryRepo: Record<string, ReturnType<typeof jest.fn>>;
    slaveRepo: Record<string, ReturnType<typeof jest.fn>>;
    createQueryRunner: ReturnType<typeof jest.fn>;
    release: ReturnType<typeof jest.fn>;
    lagQuery: ReturnType<typeof jest.fn>;
  } {
    const createQueryBuilderMock: (
      rawResult: Array<Record<string, unknown>>,
      countResult: number,
    ) => Record<string, ReturnType<typeof jest.fn>> = (
      rawResult: Array<Record<string, unknown>>,
      countResult: number,
    ): Record<string, ReturnType<typeof jest.fn>> => {
      const qb: Record<string, ReturnType<typeof jest.fn>> = {
        select: jest.fn().mockReturnThis(),
        addSelect: jest.fn().mockReturnThis(),
        where: jest.fn().mockReturnThis(),
        skip: jest.fn().mockReturnThis(),
        take: jest.fn().mockReturnThis(),
        groupBy: jest.fn().mockReturnThis(),
        addGroupBy: jest.fn().mockReturnThis(),
        addOrderBy: jest.fn().mockReturnThis(),
        limit: jest.fn().mockReturnThis(),
        setParameters: jest.fn().mockReturnThis(),
        setFindOptions: jest.fn().mockReturnThis(),
        getCount: jest.fn(async () => {
          if (options.throwOnQuery) {
            throw options.throwOnQuery;
          }
          return countResult;
        }),
        getRawMany: jest.fn(async () => {
          if (options.throwOnQuery) {
            throw options.throwOnQuery;
          }
          return rawResult;
        }),
      };
      return qb;
    };

    const primaryRepo: Record<string, ReturnType<typeof jest.fn>> = {
      find: jest.fn(async () => {
        return options.findResult ?? [];
      }),
      count: jest.fn(async () => {
        return options.countResult ?? 0;
      }),
      createQueryBuilder: jest.fn(() => {
        return createQueryBuilderMock(
          options.rawResult ?? [{ total: "1" }],
          options.countResult ?? 1,
        );
      }),
      metadata: {
        findRelationWithPropertyPath: () => {
          return undefined;
        },
      } as unknown as ReturnType<typeof jest.fn>,
    };

    const slaveRepo: Record<string, ReturnType<typeof jest.fn>> = {
      find: jest.fn(async () => {
        if (options.throwOnQuery) {
          throw options.throwOnQuery;
        }
        return options.findResult ?? [];
      }),
      count: jest.fn(async () => {
        if (options.throwOnQuery) {
          throw options.throwOnQuery;
        }
        return options.countResult ?? 0;
      }),
      createQueryBuilder: jest.fn(() => {
        return createQueryBuilderMock(
          options.rawResult ?? [{ total: "42" }],
          options.countResult ?? 7,
        );
      }),
      metadata: {
        findRelationWithPropertyPath: () => {
          return undefined;
        },
      } as unknown as ReturnType<typeof jest.fn>,
    };

    const release: ReturnType<typeof jest.fn> = jest.fn(async () => {
      return undefined;
    });

    const lagQuery: ReturnType<typeof jest.fn> = jest.fn(async () => {
      if (options.throwOnLagQuery) {
        throw options.throwOnLagQuery;
      }

      return options.lagRows ?? [{ lagInMs: 0 }];
    });

    const queryRunner: QueryRunner = {
      manager: {
        getRepository: jest.fn(() => {
          return slaveRepo as unknown as Repository<WhatsAppLog>;
        }),
      },
      query: lagQuery,
      release: release,
    } as unknown as QueryRunner;

    const createQueryRunner: ReturnType<typeof jest.fn> = jest.fn(() => {
      return queryRunner;
    });

    const fakeDataSource: DataSource = {
      driver: {
        isReplicated: options.hasReplica,
      },
      getRepository: jest.fn(() => {
        return primaryRepo as unknown as Repository<WhatsAppLog>;
      }),
      createQueryRunner: createQueryRunner,
    } as unknown as DataSource;

    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue(fakeDataSource);
    jest
      .spyOn(PostgresAppInstance, "hasReadReplica")
      .mockReturnValue(options.hasReplica);

    return { primaryRepo, slaveRepo, createQueryRunner, release, lagQuery };
  }

  test("routes findBy, findOneBy, findOneById, countBy, and aggregateBy to slave QueryRunner when useReadReplica=true and replica exists", async () => {
    const row: WhatsAppLog = new WhatsAppLog();
    row._id = ObjectID.generate().toString();

    const mocks: ReturnType<typeof setupMockReplica> = setupMockReplica({
      hasReplica: true,
      findResult: [row],
      countResult: 9,
      rawResult: [{ total: "42" }],
    });

    const service: DatabaseService<WhatsAppLog> =
      new DatabaseService<WhatsAppLog>(WhatsAppLog);

    const list: Array<WhatsAppLog> = await service.findBy({
      query: {},
      limit: 10,
      skip: 0,
      select: { _id: true },
      props: { isRoot: true },
      useReadReplica: true,
    });
    expect(list).toHaveLength(1);

    const one: WhatsAppLog | null = await service.findOneBy({
      query: {},
      select: { _id: true },
      props: { isRoot: true },
      useReadReplica: true,
    });
    expect(one?._id).toBe(row._id);

    const byId: WhatsAppLog | null = await service.findOneById({
      id: new ObjectID(row._id),
      select: { _id: true },
      props: { isRoot: true },
      useReadReplica: true,
    });
    expect(byId?._id).toBe(row._id);

    const count: PositiveNumber = await service.countBy({
      query: {},
      props: { isRoot: true },
      useReadReplica: true,
    });
    expect(count.toNumber()).toBe(9);

    const distinctCount: PositiveNumber = await service.countBy({
      query: {},
      distinctOn: "projectId",
      props: { isRoot: true },
      useReadReplica: true,
    });
    expect(distinctCount.toNumber()).toBe(9);

    const agg: Array<AggregateRow> = await service.aggregateBy({
      query: {},
      select: [{ expression: "COUNT(*)", alias: "total" }],
      props: { isRoot: true },
      useReadReplica: true,
    });
    expect(agg).toEqual([{ total: "42" }]);

    // Every call opened a "slave" runner and released it, never touching primary.
    expect(mocks.createQueryRunner).toHaveBeenCalledTimes(6);
    for (const call of mocks.createQueryRunner.mock.calls) {
      expect(call).toEqual(["slave"]);
    }
    expect(mocks.release).toHaveBeenCalledTimes(6);
    expect(mocks.primaryRepo["find"]).not.toHaveBeenCalled();
    expect(mocks.primaryRepo["count"]).not.toHaveBeenCalled();
    expect(mocks.primaryRepo["createQueryBuilder"]).not.toHaveBeenCalled();
  });

  test("falls back cleanly to primary repository when no read replica is configured", async () => {
    const mocks: ReturnType<typeof setupMockReplica> = setupMockReplica({
      hasReplica: false,
      findResult: [],
      countResult: 3,
      rawResult: [{ total: "3" }],
    });

    const service: DatabaseService<WhatsAppLog> =
      new DatabaseService<WhatsAppLog>(WhatsAppLog);

    await service.findBy({
      query: {},
      limit: 10,
      skip: 0,
      select: { _id: true },
      props: { isRoot: true },
      useReadReplica: true,
    });

    const count: PositiveNumber = await service.countBy({
      query: {},
      props: { isRoot: true },
      useReadReplica: true,
    });
    expect(count.toNumber()).toBe(3);

    await service.aggregateBy({
      query: {},
      select: [{ expression: "COUNT(*)", alias: "total" }],
      props: { isRoot: true },
      useReadReplica: true,
    });

    expect(mocks.createQueryRunner).not.toHaveBeenCalled();
    expect(mocks.primaryRepo["find"]).toHaveBeenCalledTimes(1);
    expect(mocks.primaryRepo["count"]).toHaveBeenCalledTimes(1);
    expect(mocks.primaryRepo["createQueryBuilder"]).toHaveBeenCalledTimes(1);
  });

  test("stays on primary when useReadReplica is omitted or false even if replica is configured", async () => {
    const mocks: ReturnType<typeof setupMockReplica> = setupMockReplica({
      hasReplica: true,
      findResult: [],
      countResult: 5,
    });

    const service: DatabaseService<WhatsAppLog> =
      new DatabaseService<WhatsAppLog>(WhatsAppLog);

    await service.findBy({
      query: {},
      limit: 10,
      skip: 0,
      select: { _id: true },
      props: { isRoot: true },
    });

    await service.countBy({
      query: {},
      props: { isRoot: true },
      useReadReplica: false,
    });

    expect(mocks.createQueryRunner).not.toHaveBeenCalled();
    expect(mocks.primaryRepo["find"]).toHaveBeenCalledTimes(1);
    expect(mocks.primaryRepo["count"]).toHaveBeenCalledTimes(1);
  });

  test("always releases the slave QueryRunner even when the query rejects", async () => {
    const mocks: ReturnType<typeof setupMockReplica> = setupMockReplica({
      hasReplica: true,
      throwOnQuery: new Error("standby reset"),
    });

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
    ).rejects.toThrow("standby reset");

    expect(mocks.createQueryRunner).toHaveBeenCalledWith("slave");
    expect(mocks.release).toHaveBeenCalledTimes(1);
  });

  /*
   * #12186: the replica serves a read only while it is close behind the
   * primary, asked on the slave runner that would serve it - and a read it
   * does not serve is the primary's, its runner released.
   */
  describe("asks the replica how far behind it is first (#12186)", () => {
    beforeEach(() => {
      ReadReplicaRouting.resetForTests();
      PostgresAppInstance.resetReadReplicaFallbackStats();
    });

    test("asks on the slave runner, once a read, before the read", async () => {
      const mocks: ReturnType<typeof setupMockReplica> = setupMockReplica({
        hasReplica: true,
        countResult: 4,
        lagRows: [{ lagInMs: "250" }],
      });

      const service: DatabaseService<WhatsAppLog> =
        new DatabaseService<WhatsAppLog>(WhatsAppLog);

      const count: PositiveNumber = await service.countBy({
        query: {},
        props: { isRoot: true },
        useReadReplica: true,
      });

      expect(count.toNumber()).toBe(4);
      expect(mocks.lagQuery).toHaveBeenCalledTimes(1);
      expect(mocks.lagQuery).toHaveBeenCalledWith(ReadReplicaRouting.LAG_QUERY);
      expect(mocks.slaveRepo["count"]).toHaveBeenCalledTimes(1);
      expect(mocks.lagQuery.mock.invocationCallOrder[0]!).toBeLessThan(
        mocks.slaveRepo["count"]!.mock.invocationCallOrder[0]!,
      );
      expect(mocks.primaryRepo["count"]).not.toHaveBeenCalled();
      expect(mocks.release).toHaveBeenCalledTimes(1);
      expect(ReadReplicaRouting.getStats().servedByReplica).toBe(1);
      expect(ReadReplicaRouting.getStats().keptOnPrimaryForLag).toBe(0);
    });

    test.each([
      ["further behind than MAX_LAG_IN_MS", [{ lagInMs: "1001" }]],
      ["far behind", [{ lagInMs: 3_600_000 }]],
      ["cut off from the primary (NULL)", [{ lagInMs: null }]],
      ["answering nothing", []],
      ["answering something that is no number", [{ lagInMs: "soon" }]],
    ])(
      "a replica %s leaves the read to the primary",
      async (_name: string, lagRows: Array<Record<string, unknown>>) => {
        const mocks: ReturnType<typeof setupMockReplica> = setupMockReplica({
          hasReplica: true,
          findResult: [],
          countResult: 6,
          lagRows: lagRows,
        });

        const service: DatabaseService<WhatsAppLog> =
          new DatabaseService<WhatsAppLog>(WhatsAppLog);

        const count: PositiveNumber = await service.countBy({
          query: {},
          props: { isRoot: true },
          useReadReplica: true,
        });

        await service.findBy({
          query: {},
          limit: 10,
          skip: 0,
          select: { _id: true },
          props: { isRoot: true },
          useReadReplica: true,
        });

        expect(count.toNumber()).toBe(6);
        expect(mocks.slaveRepo["count"]).not.toHaveBeenCalled();
        expect(mocks.slaveRepo["find"]).not.toHaveBeenCalled();
        expect(mocks.primaryRepo["count"]).toHaveBeenCalledTimes(1);
        expect(mocks.primaryRepo["find"]).toHaveBeenCalledTimes(1);
        // Each slave runner asked, then given back.
        expect(mocks.lagQuery).toHaveBeenCalledTimes(2);
        expect(mocks.release).toHaveBeenCalledTimes(2);
        expect(ReadReplicaRouting.getStats().keptOnPrimaryForLag).toBe(2);
        expect(ReadReplicaRouting.getStats().servedByReplica).toBe(0);
        // Not a failure of the replica: Admin Health is not told of one.
        expect(
          PostgresAppInstance.getReadReplicaFallbackStats().fallbackCount,
        ).toBe(0);
      },
    );

    test("exactly MAX_LAG_IN_MS behind still serves", async () => {
      const mocks: ReturnType<typeof setupMockReplica> = setupMockReplica({
        hasReplica: true,
        countResult: 2,
        lagRows: [{ lagInMs: ReadReplicaRouting.MAX_LAG_IN_MS }],
      });

      const service: DatabaseService<WhatsAppLog> =
        new DatabaseService<WhatsAppLog>(WhatsAppLog);

      await service.countBy({
        query: {},
        props: { isRoot: true },
        useReadReplica: true,
      });

      expect(mocks.slaveRepo["count"]).toHaveBeenCalledTimes(1);
      expect(mocks.primaryRepo["count"]).not.toHaveBeenCalled();
    });

    test("a replica that cannot say (no such function) leaves the read to the primary, without a fallback", async () => {
      const mocks: ReturnType<typeof setupMockReplica> = setupMockReplica({
        hasReplica: true,
        countResult: 3,
        throwOnLagQuery: Object.assign(
          new Error("function pg_last_wal_receive_lsn() does not exist"),
          { code: "42883" },
        ),
      });

      const service: DatabaseService<WhatsAppLog> =
        new DatabaseService<WhatsAppLog>(WhatsAppLog);

      const count: PositiveNumber = await service.countBy({
        query: {},
        props: { isRoot: true },
        useReadReplica: true,
      });

      expect(count.toNumber()).toBe(3);
      expect(mocks.slaveRepo["count"]).not.toHaveBeenCalled();
      expect(mocks.primaryRepo["count"]).toHaveBeenCalledTimes(1);
      expect(mocks.release).toHaveBeenCalledTimes(1);
      expect(ReadReplicaRouting.getStats().keptOnPrimaryForLag).toBe(1);
      expect(
        PostgresAppInstance.getReadReplicaFallbackStats().fallbackCount,
      ).toBe(0);
    });

    test("a replica that cannot be reached falls back to the primary and is counted as a fallback", async () => {
      const mocks: ReturnType<typeof setupMockReplica> = setupMockReplica({
        hasReplica: true,
        countResult: 8,
        throwOnLagQuery: Object.assign(new Error("connect ECONNREFUSED"), {
          code: "ECONNREFUSED",
        }),
      });

      const service: DatabaseService<WhatsAppLog> =
        new DatabaseService<WhatsAppLog>(WhatsAppLog);

      const count: PositiveNumber = await service.countBy({
        query: {},
        props: { isRoot: true },
        useReadReplica: true,
      });

      expect(count.toNumber()).toBe(8);
      expect(mocks.slaveRepo["count"]).not.toHaveBeenCalled();
      expect(mocks.primaryRepo["count"]).toHaveBeenCalledTimes(1);
      expect(mocks.release).toHaveBeenCalledTimes(1);
      expect(
        PostgresAppInstance.getReadReplicaFallbackStats().fallbackCount,
      ).toBe(1);
    });

    test("without useReadReplica, or without a replica, nothing is asked", async () => {
      const withReplica: ReturnType<typeof setupMockReplica> = setupMockReplica(
        { hasReplica: true, countResult: 1 },
      );

      const service: DatabaseService<WhatsAppLog> =
        new DatabaseService<WhatsAppLog>(WhatsAppLog);

      await service.countBy({ query: {}, props: { isRoot: true } });
      expect(withReplica.lagQuery).not.toHaveBeenCalled();
      expect(withReplica.createQueryRunner).not.toHaveBeenCalled();

      jest.restoreAllMocks();

      const withoutReplica: ReturnType<typeof setupMockReplica> =
        setupMockReplica({ hasReplica: false, countResult: 1 });

      await service.countBy({
        query: {},
        props: { isRoot: true },
        useReadReplica: true,
      });
      expect(withoutReplica.lagQuery).not.toHaveBeenCalled();
      expect(withoutReplica.createQueryRunner).not.toHaveBeenCalled();
      expect(ReadReplicaRouting.getStats()).toEqual({
        servedByReplica: 0,
        keptOnPrimaryForWrites: 0,
        keptOnPrimaryForLag: 0,
        keptOnPrimaryForMarks: 0,
      });
    });
  });
});

describe("DatabaseService.checkForUniqueValues skips auto-generated @SlugifyColumn scans", () => {
  test("does not run SELECT COUNT(*) for auto-generated slug on @SlugifyColumn models (Monitor, File)", async () => {
    const monitorService: DatabaseService<Monitor> =
      new DatabaseService<Monitor>(Monitor);
    const monitorCountSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(monitorService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));

    const monitor: Monitor = new Monitor();
    monitor.name = "API Health";
    monitor.slug = "api-health-1234567890";

    await monitorService["checkForUniqueValues"](monitor);
    expect(monitorCountSpy).not.toHaveBeenCalled();

    const fileService: DatabaseService<File> = new DatabaseService<File>(File);
    const fileCountSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(fileService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));

    const file: File = new File();
    file.name = "screenshot.png";
    file.slug = "screenshotpng-9876543210";

    await fileService["checkForUniqueValues"](file);
    expect(fileCountSpy).not.toHaveBeenCalled();
  });

  test("still checks non-slug unique columns on @SlugifyColumn models (User.email) and throws BadDataException when taken", async () => {
    const userService: DatabaseService<User> = new DatabaseService<User>(User);
    const countSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(userService, "countBy")
      .mockResolvedValue(new PositiveNumber(1));

    const user: User = new User();
    user.email = new Email("taken@example.com");
    user.slug = "taken-1234567890";

    await expect(userService["checkForUniqueValues"](user)).rejects.toThrow(
      BadDataException,
    );

    expect(countSpy).toHaveBeenCalledTimes(1);
    expect(
      Object.keys(
        (countSpy.mock.calls[0]![0] as { query: Record<string, unknown> })
          .query,
      ),
    ).toEqual(["email"]);
  });

  test("still checks unique columns on models without @SlugifyColumn (EmailVerificationToken.token)", async () => {
    const tokenService: DatabaseService<EmailVerificationToken> =
      new DatabaseService<EmailVerificationToken>(EmailVerificationToken);
    const countSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(tokenService, "countBy")
      .mockResolvedValue(new PositiveNumber(1));

    const record: EmailVerificationToken = new EmailVerificationToken();
    record.token = ObjectID.generate();

    await expect(tokenService["checkForUniqueValues"](record)).rejects.toThrow(
      BadDataException,
    );

    expect(countSpy).toHaveBeenCalledTimes(1);
    expect(
      Object.keys(
        (countSpy.mock.calls[0]![0] as { query: Record<string, unknown> })
          .query,
      ),
    ).toEqual(["token"]);
  });
});

describe("DatabaseService.hardDeleteBy unordered batch lookup & retention purges", () => {
  test("hardDeleteBy omits ORDER BY on fallback _findBy lookup when skip=0", async () => {
    const service: DatabaseService<WhatsAppLog> =
      new DatabaseService<WhatsAppLog>(WhatsAppLog);

    const findMock: ReturnType<typeof jest.fn> = jest.fn(async () => {
      return [];
    });

    jest.spyOn(service, "getRepository").mockReturnValue({
      find: findMock,
      delete: jest.fn(async () => {
        return { affected: 0 };
      }),
    } as never);

    await service.hardDeleteBy({
      query: {},
      limit: 1000,
      skip: 0,
      props: { isRoot: true },
    });

    expect(findMock).toHaveBeenCalledTimes(1);
    const findOptions: Record<string, unknown> = findMock.mock
      .calls[0]![0] as Record<string, unknown>;
    expect(findOptions["order"]).toBeUndefined();
    expect(findOptions["take"]).toBe(1000);
    expect(findOptions["skip"]).toBe(0);
    expect(findOptions["withDeleted"]).toBe(true);
  });

  test("hardDeleteBy preserves deterministic ORDER BY when skip > 0 and unordered is not set", async () => {
    const service: DatabaseService<WhatsAppLog> =
      new DatabaseService<WhatsAppLog>(WhatsAppLog);

    const findMock: ReturnType<typeof jest.fn> = jest.fn(async () => {
      return [];
    });

    jest.spyOn(service, "getRepository").mockReturnValue({
      find: findMock,
      delete: jest.fn(async () => {
        return { affected: 0 };
      }),
    } as never);

    await service.hardDeleteBy({
      query: {},
      limit: 100,
      skip: 50,
      props: { isRoot: true },
    });

    expect(findMock).toHaveBeenCalledTimes(1);
    const findOptions: Record<string, unknown> = findMock.mock
      .calls[0]![0] as Record<string, unknown>;
    expect(findOptions["order"]).toEqual({
      createdAt: "DESC",
      _id: "ASC",
    });
  });

  test("OlderRowsPurge.purgeBatch and SoftDeletedRowsPurge.purgeBatch pass unordered: true", async () => {
    const service: DatabaseService<WhatsAppLog> =
      new DatabaseService<WhatsAppLog>(WhatsAppLog);
    service.hardDeleteItemsOlderThanInDays("createdAt", 3);

    const hardDeleteSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(service, "hardDeleteBy")
      .mockResolvedValue(0);

    await OlderRowsPurge.purgeBatch(service);
    await SoftDeletedRowsPurge.purgeBatch(service);

    expect(hardDeleteSpy).toHaveBeenCalledTimes(2);
    expect(
      (hardDeleteSpy.mock.calls[0]![0] as { unordered?: boolean }).unordered,
    ).toBe(true);
    expect(
      (hardDeleteSpy.mock.calls[1]![0] as { unordered?: boolean }).unordered,
    ).toBe(true);
  });
});
