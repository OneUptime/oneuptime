import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import CacheGenerations from "../../../../Server/Infrastructure/CacheGenerations";
import Redis from "../../../../Server/Infrastructure/Redis";
import { ProjectCatalog } from "../../../../Server/Utils/DataObservability/OpenLineageIngest";
import { ProjectCatalogCache } from "../../../../Server/Utils/DataObservability/ProjectCatalogCache";
import { UsageAsset } from "../../../../Server/Utils/DataObservability/TableUsageMatching";
import { DataStoreKind } from "../../../../Types/DataSecurity/DataStoreKind";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * A project's catalog, kept per server (ProjectCatalogCache, #12282): read
 * once while the project's generation stands and for ENTRY_TTL_MS at most,
 * by all the events that ask together; read again after a change to its
 * tables - here at once, on another server once it asks Redis again - and
 * never kept where a change made elsewhere could not be seen. Each
 * "server" is its own cache over one shared Redis map.
 */

jest.mock("../../../../Server/Utils/Logger");

let redis: Map<string, string>;
let now: number;

function server(): ProjectCatalogCache {
  return new ProjectCatalogCache();
}

function catalogOf(tables: number): ProjectCatalog {
  const assets: Array<UsageAsset> = [];

  for (let index: number = 0; index < tables; index++) {
    assets.push({
      dataAssetId: `asset-${index}`,
      dataStoreId: "store-orders",
      schemaName: "public",
      name: `table_${index}`,
    });
  }

  return {
    stores: [
      {
        dataStoreId: "store-orders",
        kind: DataStoreKind.PostgreSql,
        databaseName: "orders",
        serverAddress: "orders-db",
      },
    ],
    assets,
    storeNames: new Map([["store-orders", "Orders"]]),
  };
}

// A read of the catalog, counted: each call reads a new one.
function counted(tables: number = 3): Mock<() => Promise<ProjectCatalog>> {
  return jest.fn(async (): Promise<ProjectCatalog> => {
    return catalogOf(tables);
  });
}

// A read that waits for the test to answer it.
function held(): {
  read: Mock<() => Promise<ProjectCatalog>>;
  answer: (catalog: ProjectCatalog) => void;
  fail: (error: Error) => void;
} {
  let answer: (catalog: ProjectCatalog) => void = (): void => {};
  let fail: (error: Error) => void = (): void => {};
  const read: Mock<() => Promise<ProjectCatalog>> = jest.fn(
    (): Promise<ProjectCatalog> => {
      return new Promise<ProjectCatalog>(
        (
          resolve: (catalog: ProjectCatalog) => void,
          reject: (error: Error) => void,
        ) => {
          answer = resolve;
          fail = reject;
        },
      );
    },
  );

  return {
    read,
    answer: (catalog: ProjectCatalog): void => {
      answer(catalog);
    },
    fail: (error: Error): void => {
      fail(error);
    },
  };
}

// Lets every promise that can settle settle.
async function settle(): Promise<void> {
  for (let turn: number = 0; turn < 10; turn++) {
    await Promise.resolve();
  }
}

beforeEach(() => {
  redis = new Map<string, string>();
  now = 1_000_000;

  jest.spyOn(Date, "now").mockImplementation(() => {
    return now;
  });

  jest.spyOn(Redis, "isConnected").mockReturnValue(true);

  jest
    .spyOn(GlobalCache, "getString")
    .mockImplementation(async (namespace: string, key: string) => {
      return redis.get(`${namespace}-${key}`) ?? null;
    });

  jest
    .spyOn(GlobalCache, "setString")
    .mockImplementation(
      async (namespace: string, key: string, value: string) => {
        redis.set(`${namespace}-${key}`, value);
      },
    );
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("ProjectCatalogCache", () => {
  const projectId: ObjectID = ObjectID.generate();
  const otherProjectId: ObjectID = ObjectID.generate();

  test("100 events of a project, one after another, read its catalog once", async () => {
    const cache: ProjectCatalogCache = server();
    const read: Mock<() => Promise<ProjectCatalog>> = counted();
    const catalogs: Array<ProjectCatalog> = [];

    for (let event: number = 0; event < 100; event++) {
      catalogs.push(await cache.getCatalog(projectId, read));
      now += 500;
    }

    expect(read).toHaveBeenCalledTimes(1);
    // The very catalog read, shared.
    expect(new Set(catalogs).size).toBe(1);
    expect(catalogs[0]!.assets).toHaveLength(3);
  });

  test("the events that ask together share one read", async () => {
    const cache: ProjectCatalogCache = server();
    const read: Mock<() => Promise<ProjectCatalog>> = counted();

    const catalogs: Array<ProjectCatalog> = await Promise.all(
      Array.from({ length: 100 }, () => {
        return cache.getCatalog(projectId, read);
      }),
    );

    expect(read).toHaveBeenCalledTimes(1);
    expect(new Set(catalogs).size).toBe(1);
  });

  test("a catalog is read again once ENTRY_TTL_MS has passed, whatever happens", async () => {
    const cache: ProjectCatalogCache = server();
    const read: Mock<() => Promise<ProjectCatalog>> = counted();

    await cache.getCatalog(projectId, read);

    now += ProjectCatalogCache.ENTRY_TTL_MS - 1;
    await cache.getCatalog(projectId, read);
    expect(read).toHaveBeenCalledTimes(1);

    now += 1;
    await cache.getCatalog(projectId, read);
    expect(read).toHaveBeenCalledTimes(2);
  });

  test("a clock moved back reads again rather than keep a catalog for longer", async () => {
    const cache: ProjectCatalogCache = server();
    const read: Mock<() => Promise<ProjectCatalog>> = counted();

    await cache.getCatalog(projectId, read);

    now -= 1000;
    await cache.getCatalog(projectId, read);

    expect(read).toHaveBeenCalledTimes(2);
  });

  test("a change to a project's tables is seen at once here, and on another server once it asks Redis again", async () => {
    const here: ProjectCatalogCache = server();
    const there: ProjectCatalogCache = server();
    const readHere: Mock<() => Promise<ProjectCatalog>> = counted();
    const readThere: Mock<() => Promise<ProjectCatalog>> = counted();

    await here.getCatalog(projectId, readHere);
    await there.getCatalog(projectId, readThere);

    await here.forgetProjects([projectId]);

    await here.getCatalog(projectId, readHere);
    expect(readHere).toHaveBeenCalledTimes(2);

    // The other server goes by the generation it read, for a moment.
    await there.getCatalog(projectId, readThere);
    expect(readThere).toHaveBeenCalledTimes(1);

    now += CacheGenerations.getSharedReadTtlMs() + 1;
    await there.getCatalog(projectId, readThere);
    expect(readThere).toHaveBeenCalledTimes(2);

    // And keeps what it read then.
    await there.getCatalog(projectId, readThere);
    expect(readThere).toHaveBeenCalledTimes(2);
  });

  test("a change to one project's tables leaves another's catalog kept", async () => {
    const cache: ProjectCatalogCache = server();
    const read: Mock<() => Promise<ProjectCatalog>> = counted();
    const readOther: Mock<() => Promise<ProjectCatalog>> = counted();

    await cache.getCatalog(projectId, read);
    await cache.getCatalog(otherProjectId, readOther);

    await cache.forgetProjects([projectId, null, undefined, ""]);

    await cache.getCatalog(projectId, read);
    await cache.getCatalog(otherProjectId, readOther);

    expect(read).toHaveBeenCalledTimes(2);
    expect(readOther).toHaveBeenCalledTimes(1);
  });

  test("a read a change overtook answers the events that asked before it, and none after", async () => {
    const cache: ProjectCatalogCache = server();
    const slow: ReturnType<typeof held> = held();

    const asked: Promise<ProjectCatalog> = cache.getCatalog(
      projectId,
      slow.read,
    );

    await settle();
    expect(slow.read).toHaveBeenCalledTimes(1);

    // A collection found tables while the read was under way.
    await cache.forgetProjects([projectId]);

    const before: ProjectCatalog = catalogOf(1);
    slow.answer(before);

    expect(await asked).toBe(before);

    const read: Mock<() => Promise<ProjectCatalog>> = counted(2);
    const after: ProjectCatalog = await cache.getCatalog(projectId, read);

    expect(read).toHaveBeenCalledTimes(1);
    expect(after.assets).toHaveLength(2);
  });

  test("nothing is kept while Redis is not connected: each event reads, as before", async () => {
    const cache: ProjectCatalogCache = server();
    const read: Mock<() => Promise<ProjectCatalog>> = counted();

    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    await cache.getCatalog(projectId, read);
    await cache.getCatalog(projectId, read);

    expect(read).toHaveBeenCalledTimes(2);
    expect(cache.getTablesKept()).toBe(0);
  });

  test("nothing is kept under a generation Redis did not answer", async () => {
    const cache: ProjectCatalogCache = server();
    const read: Mock<() => Promise<ProjectCatalog>> = counted();

    jest
      .spyOn(GlobalCache, "getString")
      .mockRejectedValue(new Error("Redis is gone"));

    await cache.getCatalog(projectId, read);
    now += CacheGenerations.getSharedReadTtlMs() + 1;
    await cache.getCatalog(projectId, read);

    expect(read).toHaveBeenCalledTimes(2);
    expect(cache.getTablesKept()).toBe(0);
  });

  test("a read that fails is not kept: the events that shared it all hear it, and the next event reads again", async () => {
    const cache: ProjectCatalogCache = server();
    const failing: ReturnType<typeof held> = held();

    const asked: Array<Promise<ProjectCatalog>> = Array.from(
      { length: 5 },
      () => {
        return cache.getCatalog(projectId, failing.read);
      },
    );

    await settle();
    failing.fail(new Error("Postgres timed out"));

    for (const ask of asked) {
      await expect(ask).rejects.toThrow("Postgres timed out");
    }

    expect(failing.read).toHaveBeenCalledTimes(1);

    const read: Mock<() => Promise<ProjectCatalog>> = counted();

    await cache.getCatalog(projectId, read);
    await cache.getCatalog(projectId, read);

    expect(read).toHaveBeenCalledTimes(1);
  });

  test("a read that throws before it starts fails the event, and is not kept", async () => {
    const cache: ProjectCatalogCache = server();

    await expect(
      cache.getCatalog(projectId, (): Promise<ProjectCatalog> => {
        throw new Error("no pool");
      }),
    ).rejects.toThrow("no pool");

    const read: Mock<() => Promise<ProjectCatalog>> = counted();

    await cache.getCatalog(projectId, read);
    expect(read).toHaveBeenCalledTimes(1);
  });

  test("the catalogs kept hold MAX_TABLES_KEPT tables at most, the one used longest ago let go first", async () => {
    const cache: ProjectCatalogCache = server();
    const third: number = Math.floor(ProjectCatalogCache.MAX_TABLES_KEPT / 3);
    const projects: Array<ObjectID> = [
      ObjectID.generate(),
      ObjectID.generate(),
      ObjectID.generate(),
      ObjectID.generate(),
    ];
    const reads: Array<Mock<() => Promise<ProjectCatalog>>> = projects.map(
      () => {
        return counted(third);
      },
    );

    for (let index: number = 0; index < 3; index++) {
      await cache.getCatalog(projects[index]!, reads[index]!);
    }

    expect(cache.getTablesKept()).toBe(third * 3);

    // The first is used again: the second is now the one used longest ago.
    await cache.getCatalog(projects[0]!, reads[0]!);
    await cache.getCatalog(projects[3]!, reads[3]!);
    await settle();

    expect(cache.getTablesKept()).toBe(third * 3);
    expect(cache.getTablesKept()).toBeLessThanOrEqual(
      ProjectCatalogCache.MAX_TABLES_KEPT,
    );

    // The first, third and fourth are kept; the second, let go, is read again.
    for (const index of [0, 2, 3, 1]) {
      await cache.getCatalog(projects[index]!, reads[index]!);
    }

    expect(
      reads.map((read: Mock<() => Promise<ProjectCatalog>>) => {
        return read.mock.calls.length;
      }),
    ).toEqual([1, 2, 1, 1]);
  });

  test("a catalog larger than all the catalogs kept may hold is used, not kept", async () => {
    const cache: ProjectCatalogCache = server();
    const read: Mock<() => Promise<ProjectCatalog>> = counted(
      ProjectCatalogCache.MAX_TABLES_KEPT + 1,
    );

    const first: ProjectCatalog = await cache.getCatalog(projectId, read);
    await settle();

    expect(first.assets).toHaveLength(ProjectCatalogCache.MAX_TABLES_KEPT + 1);
    expect(cache.getTablesKept()).toBe(0);

    await cache.getCatalog(projectId, read);
    expect(read).toHaveBeenCalledTimes(2);
  });

  test("a catalog run out is let go once another project's event comes", async () => {
    const cache: ProjectCatalogCache = server();

    await cache.getCatalog(projectId, counted(10));
    await settle();
    expect(cache.getTablesKept()).toBe(10);

    now += ProjectCatalogCache.ENTRY_TTL_MS;
    await cache.getCatalog(otherProjectId, counted(4));
    await settle();

    expect(cache.getTablesKept()).toBe(4);
  });

  test("a change lets this server's catalog go at once", async () => {
    const cache: ProjectCatalogCache = server();

    await cache.getCatalog(projectId, counted(10));
    await settle();
    expect(cache.getTablesKept()).toBe(10);

    await cache.forgetProjects([projectId]);

    expect(cache.getTablesKept()).toBe(0);
  });

  test("a change that Redis does not take still counts here, and never throws", async () => {
    const cache: ProjectCatalogCache = server();
    const read: Mock<() => Promise<ProjectCatalog>> = counted();

    await cache.getCatalog(projectId, read);

    jest
      .spyOn(GlobalCache, "setString")
      .mockRejectedValue(new Error("Redis is gone"));

    await expect(cache.forgetProjects([projectId])).resolves.toBeUndefined();

    await cache.getCatalog(projectId, read);
    expect(read).toHaveBeenCalledTimes(2);
  });
});
