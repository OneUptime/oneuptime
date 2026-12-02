import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import Dashboard from "../../../../Models/DatabaseModels/Dashboard";
import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import Redis from "../../../../Server/Infrastructure/Redis";
import DashboardReadCache, {
  CachedDashboardImage,
  PUBLIC_DASHBOARD_SHARED_DATA_NAMESPACE,
} from "../../../../Server/Utils/Dashboard/DashboardReadCache";
import ObjectID from "../../../../Types/ObjectID";

class FakeRedisForGenerations {
  private values: Map<string, string> = new Map();

  public async get(key: string): Promise<string | null> {
    return this.values.get(key) ?? null;
  }

  public async set(
    key: string,
    value: string,
    ...args: Array<unknown>
  ): Promise<string | null> {
    if (args.includes("NX") && this.values.has(key)) {
      return null;
    }
    this.values.set(key, value);
    return "OK";
  }

  public async incr(key: string): Promise<number> {
    const next: number = Number(this.values.get(key) || "0") + 1;
    this.values.set(key, String(next));
    return next;
  }

  public async expire(): Promise<number> {
    return 1;
  }

  public pipeline(): {
    incr: (key: string) => unknown;
    expire: (key: string, ttl: number) => unknown;
    exec: () => Promise<Array<[Error | null, unknown]>>;
  } {
    const ops: Array<() => Promise<unknown>> = [];
    const pipe: {
      incr: (key: string) => unknown;
      expire: (key: string, ttl: number) => unknown;
      exec: () => Promise<Array<[Error | null, unknown]>>;
    } = {
      incr: (key: string) => {
        ops.push(() => {
          return this.incr(key);
        });
        return pipe;
      },
      expire: () => {
        ops.push(async () => {
          return 1;
        });
        return pipe;
      },
      exec: async (): Promise<Array<[Error | null, unknown]>> => {
        const results: Array<[Error | null, unknown]> = [];
        for (const op of ops) {
          results.push([null, await op()]);
        }
        return results;
      },
    };
    return pipe;
  }
}

describe("DashboardReadCache", () => {
  let fakeRedis: FakeRedisForGenerations;
  let sharedStore: Map<string, string>;

  beforeEach(() => {
    DashboardReadCache.clear();
    fakeRedis = new FakeRedisForGenerations();
    sharedStore = new Map<string, string>();

    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest.spyOn(Redis, "getClient").mockReturnValue(fakeRedis as never);

    jest
      .spyOn(GlobalCache, "getString")
      .mockImplementation(async (namespace: string, key: string) => {
        return sharedStore.get(`${namespace}:${key}`) ?? null;
      });
    jest
      .spyOn(GlobalCache, "setString")
      .mockImplementation(
        async (namespace: string, key: string, value: string) => {
          sharedStore.set(`${namespace}:${key}`, value);
        },
      );
  });

  afterEach(() => {
    DashboardReadCache.clear();
    jest.restoreAllMocks();
  });

  it("bypasses caching safely when Redis is disconnected so cross-pod revocations never serve stale data", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    jest.spyOn(Redis, "getClient").mockReturnValue(null);
    jest
      .spyOn(GlobalCache, "getString")
      .mockRejectedValue(new Error("Cache is not connected"));

    const dashboardId: ObjectID = ObjectID.generate();
    const readAccess: ReturnType<
      typeof jest.fn<() => Promise<Dashboard | null>>
    > = jest
      .fn<() => Promise<Dashboard | null>>()
      .mockResolvedValue(new Dashboard());
    const readQuery: ReturnType<typeof jest.fn<() => Promise<string>>> = jest
      .fn<() => Promise<string>>()
      .mockResolvedValue("live-value");

    await DashboardReadCache.getOrReadAccessColumns({
      dashboardId,
      read: readAccess,
    });
    await DashboardReadCache.getOrReadAccessColumns({
      dashboardId,
      read: readAccess,
    });
    expect(readAccess).toHaveBeenCalledTimes(2);

    await DashboardReadCache.getOrQuery({
      dashboardId,
      endpoint: "metrics-aggregate",
      keyPayload: { metric: "cpu" },
      read: readQuery,
    });
    await DashboardReadCache.getOrQuery({
      dashboardId,
      endpoint: "metrics-aggregate",
      keyPayload: { metric: "cpu" },
      read: readQuery,
    });
    expect(readQuery).toHaveBeenCalledTimes(2);
  });

  it("caches access columns and view config in L1+Redis and invalidates immediately on dashboard update", async () => {
    const dashboardId: ObjectID = ObjectID.generate();
    const projectId: ObjectID = ObjectID.generate();
    const dashboard: Dashboard = new Dashboard();
    dashboard._id = dashboardId.toString();
    dashboard.projectId = projectId;
    dashboard.dashboardViewConfig = { components: [{ id: "w1" }] } as never;

    const readViewConfig: ReturnType<
      typeof jest.fn<() => Promise<Dashboard | null>>
    > = jest.fn<() => Promise<Dashboard | null>>().mockResolvedValue(dashboard);

    const first: Dashboard | null =
      await DashboardReadCache.getOrReadViewConfig({
        dashboardId,
        read: readViewConfig,
      });
    const second: Dashboard | null =
      await DashboardReadCache.getOrReadViewConfig({
        dashboardId,
        read: readViewConfig,
      });

    expect(first?.projectId).toBe(projectId);
    expect(second?.projectId).toBe(projectId);
    expect(readViewConfig).toHaveBeenCalledTimes(1);

    // Invalidating bumps the generation so the next read fetches fresh data.
    await DashboardReadCache.invalidateDashboard(dashboardId);

    const updated: Dashboard = new Dashboard();
    updated._id = dashboardId.toString();
    updated.projectId = projectId;
    updated.dashboardViewConfig = { components: [{ id: "w2" }] } as never;
    readViewConfig.mockResolvedValueOnce(updated);

    const third: Dashboard | null =
      await DashboardReadCache.getOrReadViewConfig({
        dashboardId,
        read: readViewConfig,
      });
    expect(third?.dashboardViewConfig).toEqual({ components: [{ id: "w2" }] });
    expect(readViewConfig).toHaveBeenCalledTimes(2);
  });

  it("snaps timestamps to 10-second windows and ignores object key order in query cache keys", () => {
    const h1: string = DashboardReadCache.hashSnappedPayload({
      b: 2,
      a: 1,
      startDate: new Date("2026-11-29T18:00:01.200Z"),
      endDate: "2026-11-29T18:05:09.999Z",
      wrapped: { _type: "DateTime", value: "2026-11-29T18:00:04.500Z" },
    });

    const h2: string = DashboardReadCache.hashSnappedPayload({
      wrapped: { _type: "DateTime", value: "2026-11-29T18:00:08.900Z" },
      endDate: "2026-11-29T18:05:00.001Z",
      startDate: new Date("2026-11-29T18:00:09.100Z"),
      a: 1,
      b: 2,
    });

    const hDifferentBucket: string = DashboardReadCache.hashSnappedPayload({
      a: 1,
      b: 2,
      startDate: new Date("2026-11-29T18:00:10.000Z"),
      endDate: "2026-11-29T18:05:00.001Z",
      wrapped: { _type: "DateTime", value: "2026-11-29T18:00:08.900Z" },
    });

    expect(h1).toBe(h2);
    expect(hDifferentBucket).not.toBe(h1);
  });

  it("coalesces concurrent widget queries via SingleFlight and hydrates from Redis across pods", async () => {
    const dashboardId: ObjectID = ObjectID.generate();
    let release: (() => void) | null = null;
    const readQuery: ReturnType<
      typeof jest.fn<() => Promise<{ series: Array<number> }>>
    > = jest
      .fn<() => Promise<{ series: Array<number> }>>()
      .mockImplementation(() => {
        return new Promise<{ series: Array<number> }>(
          (resolve: (value: { series: Array<number> }) => void) => {
            release = () => {
              resolve({ series: [10, 20, 30] });
            };
          },
        );
      });

    const payloadA: Record<string, unknown> = {
      metric: "cpu.usage",
      start: "2026-11-29T18:00:02.100Z",
    };
    const payloadB: Record<string, unknown> = {
      start: "2026-11-29T18:00:07.800Z",
      metric: "cpu.usage",
    };

    const calls: Array<Promise<{ series: Array<number> }>> = [
      DashboardReadCache.getOrQuery({
        dashboardId,
        endpoint: "metrics-aggregate",
        keyPayload: payloadA,
        read: readQuery,
      }),
      DashboardReadCache.getOrQuery({
        dashboardId,
        endpoint: "metrics-aggregate",
        keyPayload: payloadB,
        read: readQuery,
      }),
    ];

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 10);
    });
    expect(release).not.toBeNull();
    release!();

    const results: Array<{ series: Array<number> }> = await Promise.all(calls);
    expect(results).toEqual([
      { series: [10, 20, 30] },
      { series: [10, 20, 30] },
    ]);
    expect(readQuery).toHaveBeenCalledTimes(1);

    // Simulate a second pod with empty L1 reading from shared Redis (L2).
    const keysStored: Array<string> = Array.from(sharedStore.keys()).filter(
      (k: string) => {
        return k.startsWith(`${PUBLIC_DASHBOARD_SHARED_DATA_NAMESPACE}:query|`);
      },
    );
    expect(keysStored).toHaveLength(1);

    DashboardReadCache.clear();
    // Generation still exists in fakeRedis; second pod hydrates from sharedStore without calling readQuery!
    const fromL2: { series: Array<number> } =
      await DashboardReadCache.getOrQuery({
        dashboardId,
        endpoint: "metrics-aggregate",
        keyPayload: payloadA,
        read: readQuery,
        fromRedis: (raw: unknown): { series: Array<number> } => {
          return raw as { series: Array<number> };
        },
      });
    expect(fromL2).toEqual({ series: [10, 20, 30] });
    expect(readQuery).toHaveBeenCalledTimes(1);
  });

  it("caches binary dashboard images with strong SHA-256 ETag and invalidates on dashboard update", async () => {
    const dashboardId: ObjectID = ObjectID.generate();
    const pngBytes: Buffer = Buffer.from([0x89, 0x50, 0x4e, 0x47, 1, 2, 3]);
    const readImage: ReturnType<
      typeof jest.fn<
        () => Promise<{
          bytes: Buffer;
          fileType: string | undefined;
          name: string | undefined;
        } | null>
      >
    > = jest
      .fn<
        () => Promise<{
          bytes: Buffer;
          fileType: string | undefined;
          name: string | undefined;
        } | null>
      >()
      .mockResolvedValue({
        bytes: pngBytes,
        fileType: "image/png",
        name: "logo.png",
      });

    const first: CachedDashboardImage | null =
      await DashboardReadCache.getOrReadImage({
        dashboardId,
        relation: "logoFile",
        read: readImage,
      });
    const second: CachedDashboardImage | null =
      await DashboardReadCache.getOrReadImage({
        dashboardId,
        relation: "logoFile",
        read: readImage,
      });

    expect(first).not.toBeNull();
    expect(first!.etag).toMatch(/^"[0-9a-f]{32}"$/);
    expect(second).toEqual(first);
    expect(readImage).toHaveBeenCalledTimes(1);

    await DashboardReadCache.invalidateDashboard(dashboardId);

    const updatedBytes: Buffer = Buffer.from([0x89, 0x50, 0x4e, 0x47, 9, 9, 9]);
    readImage.mockResolvedValueOnce({
      bytes: updatedBytes,
      fileType: "image/png",
      name: "logo-v2.png",
    });

    const third: CachedDashboardImage | null =
      await DashboardReadCache.getOrReadImage({
        dashboardId,
        relation: "logoFile",
        read: readImage,
      });

    expect(third!.etag).not.toBe(first!.etag);
    expect(third!.bytes.equals(updatedBytes)).toBe(true);
    expect(readImage).toHaveBeenCalledTimes(2);
  });
});
