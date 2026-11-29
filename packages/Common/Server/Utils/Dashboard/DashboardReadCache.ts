import CacheGenerations from "../../Infrastructure/CacheGenerations";
import GlobalCache from "../../Infrastructure/GlobalCache";
import InMemoryLruCache from "../../Infrastructure/InMemoryLruCache";
import InMemoryTTLCache from "../../Infrastructure/InMemoryTTLCache";
import logger from "../Logger";
import Dashboard from "../../../Models/DatabaseModels/Dashboard";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { createHash } from "crypto";

/*
 * Multi-tier read & query cache for public dashboards.
 *
 * A single public dashboard page refresh fires one request per widget (often
 * 10-30 concurrent polls), each of which previously executed two uncached
 * Postgres queries (access columns + the full dashboardViewConfig JSONB) and
 * an uncached ClickHouse/Postgres widget query.
 *
 * Tiers and invalidation:
 *   - Generations are owned by CacheGenerations (shared via Redis, bumped
 *     immediately on Dashboard update/delete via DashboardService hooks).
 *   - Access columns (PUBLIC_DASHBOARD_ACCESS_SELECT): 5s L1 cache kept ONLY
 *     while the generation is read from Redis (keepOnlyWhileShared semantics),
 *     so making a dashboard private or archiving it takes effect immediately
 *     on the writer pod and within 1s everywhere else, and fails closed to live
 *     DB reads whenever Redis is unreachable.
 *   - dashboardViewConfig / SEO / overview: 15s L1 + Redis cache with
 *     single-flight coalescing, invalidated via CacheGenerations.
 *   - Widget query responses (/metrics-aggregate, /resource-list,
 *     /promql-query, /slo-history-aggregate): 10s snapped-window L1 + Redis +
 *     SingleFlight cache. Timestamps are snapped to 10-second buckets so
 *     concurrent viewers hitting the same relative time window coalesce onto a
 *     single ClickHouse/Postgres query. ALWAYS invoked AFTER hasReadAccess and
 *     widget policy sanitization succeed.
 *   - Binary dashboard images (favicon, logo, darkThemeLogo): bounded L1 LRU
 *     with strong SHA-256 ETag, invalidated via CacheGenerations.
 */

export const PUBLIC_DASHBOARD_READ_CACHE_NAMESPACE: string =
  "public-dashboard-read";

export const PUBLIC_DASHBOARD_SHARED_DATA_NAMESPACE: string =
  "public-dashboard-shared";

export interface CachedDashboardImage {
  bytes: Buffer;
  fileType: string | undefined;
  name: string | undefined;
  etag: string;
}

export interface DashboardViewConfigSnapshot {
  _id: string;
  projectId: string | null;
  dashboardViewConfig: unknown;
}

interface Boxed<T> {
  value: T;
}

const GENERATION_TTL_SECONDS: number = 24 * 60 * 60;
const ISO_TIMESTAMP_PATTERN: RegExp =
  /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})$/;

export default class DashboardReadCache {
  public static readonly ACCESS_COLUMNS_TTL_MS: number = 5_000;
  public static readonly VIEW_CONFIG_TTL_MS: number = 15_000;
  public static readonly SEO_TTL_MS: number = 15_000;
  public static readonly OVERVIEW_TTL_MS: number = 15_000;
  public static readonly IMAGE_TTL_MS: number = 60_000;
  public static readonly QUERY_TTL_MS: number = 10_000;
  public static readonly QUERY_SNAP_WINDOW_MS: number = 10_000;
  public static readonly MAX_REDIS_ENTRY_BYTES: number = 2 * 1024 * 1024;

  private static generations: CacheGenerations = new CacheGenerations({
    namespace: PUBLIC_DASHBOARD_READ_CACHE_NAMESPACE,
    ttlSeconds: GENERATION_TTL_SECONDS,
    maxKeys: 10_000,
    description: "public dashboard reads",
  });

  private static accessCache: InMemoryTTLCache<Boxed<Dashboard | null>> =
    new InMemoryTTLCache<Boxed<Dashboard | null>>(5_000);
  private static inFlightAccess: Map<string, Promise<Dashboard | null>> =
    new Map();

  private static viewConfigCache: InMemoryLruCache<Boxed<Dashboard | null>> =
    new InMemoryLruCache<Boxed<Dashboard | null>>(() => {
      return {
        maxEntries: 2_000,
        maxBytes: 64 * 1024 * 1024,
        maxEntryBytes: 4 * 1024 * 1024,
        sizeOf: (entry: Boxed<Dashboard | null>): number => {
          if (!entry.value) {
            return 64;
          }
          return Buffer.byteLength(
            JSON.stringify({
              _id: entry.value._id,
              projectId: entry.value.projectId?.toString() || null,
              dashboardViewConfig: entry.value.dashboardViewConfig,
            }),
            "utf8",
          );
        },
      };
    });
  private static inFlightViewConfig: Map<string, Promise<Dashboard | null>> =
    new Map();

  private static seoCache: InMemoryTTLCache<Boxed<JSONObject | null>> =
    new InMemoryTTLCache<Boxed<JSONObject | null>>(5_000);
  private static inFlightSeo: Map<string, Promise<JSONObject | null>> =
    new Map();

  private static overviewCache: InMemoryLruCache<Boxed<JSONObject | null>> =
    new InMemoryLruCache<Boxed<JSONObject | null>>(() => {
      return {
        maxEntries: 2_000,
        maxBytes: 64 * 1024 * 1024,
        maxEntryBytes: 4 * 1024 * 1024,
        sizeOf: (entry: Boxed<JSONObject | null>): number => {
          if (!entry.value) {
            return 64;
          }
          return Buffer.byteLength(JSON.stringify(entry.value), "utf8");
        },
      };
    });
  private static inFlightOverview: Map<string, Promise<JSONObject | null>> =
    new Map();

  private static queryCache: InMemoryLruCache<Boxed<unknown>> =
    new InMemoryLruCache<Boxed<unknown>>(() => {
      return {
        maxEntries: 4_000,
        maxBytes: 64 * 1024 * 1024,
        maxEntryBytes: 2 * 1024 * 1024,
        sizeOf: (entry: Boxed<unknown>): number => {
          try {
            return Buffer.byteLength(JSON.stringify(entry.value), "utf8");
          } catch {
            return 1024;
          }
        },
      };
    });
  private static inFlightQuery: Map<string, Promise<unknown>> = new Map();

  private static imageCache: InMemoryLruCache<
    Boxed<CachedDashboardImage | null>
  > = new InMemoryLruCache<Boxed<CachedDashboardImage | null>>(() => {
    return {
      maxEntries: 1_000,
      maxBytes: 32 * 1024 * 1024,
      maxEntryBytes: 2 * 1024 * 1024,
      sizeOf: (entry: Boxed<CachedDashboardImage | null>): number => {
        return entry.value ? entry.value.bytes.length : 64;
      },
    };
  });
  private static inFlightImage: Map<
    string,
    Promise<CachedDashboardImage | null>
  > = new Map();

  public static async invalidateDashboard(
    dashboardId: ObjectID | string,
  ): Promise<void> {
    await DashboardReadCache.invalidateDashboards([dashboardId]);
  }

  public static async invalidateDashboards(
    dashboardIds: Array<ObjectID | string>,
  ): Promise<void> {
    const keys: Array<string> = dashboardIds
      .map((id: ObjectID | string): string => {
        return id.toString().toLowerCase();
      })
      .filter((id: string): boolean => {
        return ObjectID.isValidUUID(id);
      })
      .map((id: string): string => {
        return DashboardReadCache.generationKey(id);
      });

    if (keys.length === 0) {
      return;
    }

    await DashboardReadCache.generations.bump(keys);
  }

  public static async getDashboardGeneration(
    dashboardId: ObjectID | string,
  ): Promise<{ generation: string; isShared: boolean }> {
    const id: string = dashboardId.toString().toLowerCase();
    const generation: string = await DashboardReadCache.generations.get(
      DashboardReadCache.generationKey(id),
    );

    return {
      generation,
      isShared: CacheGenerations.isSharedGeneration(generation),
    };
  }

  /*
   * Access columns (PUBLIC_DASHBOARD_ACCESS_SELECT): cached in L1 ONLY while
   * Redis provides a shared generation so privacy/archive updates propagate
   * cluster-wide within 1s and fail safe whenever Redis is down.
   */
  public static async getOrReadAccessColumns(data: {
    dashboardId: ObjectID;
    read: () => Promise<Dashboard | null>;
  }): Promise<Dashboard | null> {
    const id: string = data.dashboardId.toString().toLowerCase();
    const { generation, isShared }: { generation: string; isShared: boolean } =
      await DashboardReadCache.getDashboardGeneration(id);

    if (!isShared) {
      return await data.read();
    }

    const key: string = `access|${id}|${generation}`;
    const cached: Boxed<Dashboard | null> | undefined =
      DashboardReadCache.accessCache.get(key);

    if (cached !== undefined) {
      return cached.value;
    }

    let pending: Promise<Dashboard | null> | undefined =
      DashboardReadCache.inFlightAccess.get(key);

    if (!pending) {
      pending = data.read().then((result: Dashboard | null) => {
        if (result) {
          DashboardReadCache.accessCache.set(
            key,
            { value: result },
            DashboardReadCache.ACCESS_COLUMNS_TTL_MS,
          );
        }
        return result;
      });
      DashboardReadCache.inFlightAccess.set(key, pending);

      pending
        .catch(() => {
          // Never cache failed reads.
        })
        .finally(() => {
          if (DashboardReadCache.inFlightAccess.get(key) === pending) {
            DashboardReadCache.inFlightAccess.delete(key);
          }
        });
    }

    return await pending;
  }

  /*
   * Cached { _id, projectId, dashboardViewConfig } snapshot used by all public
   * widget data routes so 20 widget polls never re-fetch the dashboard JSONB
   * from Postgres.
   */
  public static async getOrReadViewConfig(data: {
    dashboardId: ObjectID;
    read: () => Promise<Dashboard | null>;
  }): Promise<Dashboard | null> {
    const id: string = data.dashboardId.toString().toLowerCase();
    const { generation, isShared }: { generation: string; isShared: boolean } =
      await DashboardReadCache.getDashboardGeneration(id);

    if (!isShared) {
      return await data.read();
    }

    const key: string = `view-config|${id}|${generation}`;

    const cached: Boxed<Dashboard | null> | undefined =
      DashboardReadCache.viewConfigCache.get(key);

    if (cached !== undefined) {
      return cached.value;
    }

    let pending: Promise<Dashboard | null> | undefined =
      DashboardReadCache.inFlightViewConfig.get(key);

    if (!pending) {
      pending = (async (): Promise<Dashboard | null> => {
        const fromRedis: DashboardViewConfigSnapshot | null =
          await DashboardReadCache.readJsonFromRedis<DashboardViewConfigSnapshot>(
            key,
          );

        if (fromRedis) {
          const restored: Dashboard | null =
            DashboardReadCache.snapshotToDashboard(fromRedis);
          DashboardReadCache.viewConfigCache.set(
            key,
            { value: restored },
            DashboardReadCache.VIEW_CONFIG_TTL_MS,
          );
          return restored;
        }

        const dashboard: Dashboard | null = await data.read();

        if (!dashboard || !dashboard.projectId) {
          return dashboard;
        }

        DashboardReadCache.viewConfigCache.set(
          key,
          { value: dashboard },
          DashboardReadCache.VIEW_CONFIG_TTL_MS,
        );

        const snapshot: DashboardViewConfigSnapshot = {
          _id: dashboard._id?.toString() || id,
          projectId: dashboard.projectId.toString(),
          dashboardViewConfig: dashboard.dashboardViewConfig,
        };

        void DashboardReadCache.writeJsonToRedis(
          key,
          snapshot,
          Math.ceil(DashboardReadCache.VIEW_CONFIG_TTL_MS / 1000),
        );

        return dashboard;
      })();

      DashboardReadCache.inFlightViewConfig.set(key, pending);

      pending
        .catch(() => {
          // Never cache failed reads.
        })
        .finally(() => {
          if (DashboardReadCache.inFlightViewConfig.get(key) === pending) {
            DashboardReadCache.inFlightViewConfig.delete(key);
          }
        });
    }

    return await pending;
  }

  public static async getOrReadSeo(data: {
    dashboardId: ObjectID;
    variant: "open" | "locked";
    read: () => Promise<JSONObject | null>;
  }): Promise<JSONObject | null> {
    const id: string = data.dashboardId.toString().toLowerCase();
    const { generation, isShared }: { generation: string; isShared: boolean } =
      await DashboardReadCache.getDashboardGeneration(id);

    if (!isShared) {
      return await data.read();
    }

    const key: string = `seo|${id}|${generation}|${data.variant}`;

    const cached: Boxed<JSONObject | null> | undefined =
      DashboardReadCache.seoCache.get(key);

    if (cached !== undefined) {
      return cached.value;
    }

    let pending: Promise<JSONObject | null> | undefined =
      DashboardReadCache.inFlightSeo.get(key);

    if (!pending) {
      pending = (async (): Promise<JSONObject | null> => {
        const fromRedis: JSONObject | null =
          await DashboardReadCache.readJsonFromRedis<JSONObject>(key);

        if (fromRedis) {
          DashboardReadCache.seoCache.set(
            key,
            { value: fromRedis },
            DashboardReadCache.SEO_TTL_MS,
          );
          return fromRedis;
        }

        const value: JSONObject | null = await data.read();

        if (value) {
          DashboardReadCache.seoCache.set(
            key,
            { value },
            DashboardReadCache.SEO_TTL_MS,
          );

          void DashboardReadCache.writeJsonToRedis(
            key,
            value,
            Math.ceil(DashboardReadCache.SEO_TTL_MS / 1000),
          );
        }

        return value;
      })();

      DashboardReadCache.inFlightSeo.set(key, pending);

      pending
        .catch(() => {
          // Never cache failed reads.
        })
        .finally(() => {
          if (DashboardReadCache.inFlightSeo.get(key) === pending) {
            DashboardReadCache.inFlightSeo.delete(key);
          }
        });
    }

    return await pending;
  }

  public static async getOrReadOverview(data: {
    dashboardId: ObjectID;
    read: () => Promise<JSONObject | null>;
  }): Promise<JSONObject | null> {
    const id: string = data.dashboardId.toString().toLowerCase();
    const { generation, isShared }: { generation: string; isShared: boolean } =
      await DashboardReadCache.getDashboardGeneration(id);

    if (!isShared) {
      return await data.read();
    }

    const key: string = `overview|${id}|${generation}`;

    const cached: Boxed<JSONObject | null> | undefined =
      DashboardReadCache.overviewCache.get(key);

    if (cached !== undefined) {
      return cached.value;
    }

    let pending: Promise<JSONObject | null> | undefined =
      DashboardReadCache.inFlightOverview.get(key);

    if (!pending) {
      pending = (async (): Promise<JSONObject | null> => {
        const fromRedis: JSONObject | null =
          await DashboardReadCache.readJsonFromRedis<JSONObject>(key);

        if (fromRedis) {
          DashboardReadCache.overviewCache.set(
            key,
            { value: fromRedis },
            DashboardReadCache.OVERVIEW_TTL_MS,
          );
          return fromRedis;
        }

        const value: JSONObject | null = await data.read();

        if (value) {
          DashboardReadCache.overviewCache.set(
            key,
            { value },
            DashboardReadCache.OVERVIEW_TTL_MS,
          );

          void DashboardReadCache.writeJsonToRedis(
            key,
            value,
            Math.ceil(DashboardReadCache.OVERVIEW_TTL_MS / 1000),
          );
        }

        return value;
      })();

      DashboardReadCache.inFlightOverview.set(key, pending);

      pending
        .catch(() => {
          // Never cache failed reads.
        })
        .finally(() => {
          if (DashboardReadCache.inFlightOverview.get(key) === pending) {
            DashboardReadCache.inFlightOverview.delete(key);
          }
        });
    }

    return await pending;
  }

  /*
   * Short-TTL (10s) snapped-window L1 + Redis + SingleFlight cache for public
   * dashboard widget queries (/metrics-aggregate, /resource-list,
   * /promql-query, /slo-history-aggregate).
   */
  public static async getOrQuery<T>(data: {
    dashboardId: ObjectID;
    endpoint: string;
    keyPayload: unknown;
    read: () => Promise<T>;
    toRedis?: ((value: T) => unknown) | undefined;
    fromRedis?: ((raw: unknown) => T) | undefined;
    ttlMs?: number | undefined;
    snapWindowMs?: number | undefined;
  }): Promise<T> {
    const ttlMs: number = data.ttlMs ?? DashboardReadCache.QUERY_TTL_MS;
    const snapWindowMs: number =
      data.snapWindowMs ?? DashboardReadCache.QUERY_SNAP_WINDOW_MS;
    const id: string = data.dashboardId.toString().toLowerCase();
    const { generation, isShared }: { generation: string; isShared: boolean } =
      await DashboardReadCache.getDashboardGeneration(id);

    if (!isShared) {
      return await data.read();
    }

    const queryHash: string = DashboardReadCache.hashSnappedPayload(
      data.keyPayload,
      snapWindowMs,
    );
    const key: string = `query|${id}|${generation}|${data.endpoint}|${queryHash}`;

    const cached: Boxed<unknown> | undefined =
      DashboardReadCache.queryCache.get(key);

    if (cached !== undefined) {
      return cached.value as T;
    }

    let pending: Promise<unknown> | undefined =
      DashboardReadCache.inFlightQuery.get(key);

    if (!pending) {
      pending = (async (): Promise<T> => {
        const fromRedisRaw: unknown | null =
          await DashboardReadCache.readJsonFromRedis<unknown>(key);

        if (fromRedisRaw !== null) {
          try {
            const restored: T = data.fromRedis
              ? data.fromRedis(fromRedisRaw)
              : (fromRedisRaw as T);

            DashboardReadCache.queryCache.set(key, { value: restored }, ttlMs);
            return restored;
          } catch (err) {
            logger.debug(
              `DashboardReadCache: failed to hydrate Redis query entry for ${data.endpoint}`,
            );
            logger.debug(err);
          }
        }

        const value: T = await data.read();

        DashboardReadCache.queryCache.set(key, { value }, ttlMs);

        const toStore: unknown = data.toRedis ? data.toRedis(value) : value;
        void DashboardReadCache.writeJsonToRedis(
          key,
          toStore,
          Math.max(1, Math.ceil(ttlMs / 1000)),
        );

        return value;
      })();

      DashboardReadCache.inFlightQuery.set(key, pending);

      pending
        .catch(() => {
          // Never cache failed queries.
        })
        .finally(() => {
          if (DashboardReadCache.inFlightQuery.get(key) === pending) {
            DashboardReadCache.inFlightQuery.delete(key);
          }
        });
    }

    return (await pending) as T;
  }

  /*
   * Bounded in-memory LRU cache for dashboard binary images (favicon, logo,
   * darkThemeLogo). The caller's `read` MUST hold the file to its project via
   * FileOwnership.keepProjectFile before returning bytes.
   */
  public static async getOrReadImage(data: {
    dashboardId: ObjectID;
    relation: "faviconFile" | "logoFile" | "darkThemeLogoFile";
    read: () => Promise<{
      bytes: Buffer;
      fileType: string | undefined;
      name: string | undefined;
    } | null>;
  }): Promise<CachedDashboardImage | null> {
    const id: string = data.dashboardId.toString().toLowerCase();
    const { generation, isShared }: { generation: string; isShared: boolean } =
      await DashboardReadCache.getDashboardGeneration(id);

    if (!isShared) {
      const file: {
        bytes: Buffer;
        fileType: string | undefined;
        name: string | undefined;
      } | null = await data.read();

      if (!file) {
        return null;
      }

      return {
        bytes: file.bytes,
        fileType: file.fileType,
        name: file.name,
        etag: DashboardReadCache.getETag(file.bytes),
      };
    }

    const key: string = `image|${id}|${generation}|${data.relation}`;

    const cached: Boxed<CachedDashboardImage | null> | undefined =
      DashboardReadCache.imageCache.get(key);

    if (cached !== undefined) {
      return cached.value;
    }

    let pending: Promise<CachedDashboardImage | null> | undefined =
      DashboardReadCache.inFlightImage.get(key);

    if (!pending) {
      pending = (async (): Promise<CachedDashboardImage | null> => {
        const file: {
          bytes: Buffer;
          fileType: string | undefined;
          name: string | undefined;
        } | null = await data.read();

        if (!file) {
          DashboardReadCache.imageCache.set(
            key,
            { value: null },
            DashboardReadCache.IMAGE_TTL_MS,
          );
          return null;
        }

        const cachedImage: CachedDashboardImage = {
          bytes: file.bytes,
          fileType: file.fileType,
          name: file.name,
          etag: DashboardReadCache.getETag(file.bytes),
        };

        DashboardReadCache.imageCache.set(
          key,
          { value: cachedImage },
          DashboardReadCache.IMAGE_TTL_MS,
        );

        return cachedImage;
      })();

      DashboardReadCache.inFlightImage.set(key, pending);

      pending
        .catch(() => {
          // Never cache failed image reads.
        })
        .finally(() => {
          if (DashboardReadCache.inFlightImage.get(key) === pending) {
            DashboardReadCache.inFlightImage.delete(key);
          }
        });
    }

    return await pending;
  }

  public static getETag(bytes: Buffer): string {
    return `"${createHash("sha256").update(bytes).digest("hex").slice(0, 32)}"`;
  }

  public static hashSnappedPayload(
    payload: unknown,
    snapWindowMs: number = DashboardReadCache.QUERY_SNAP_WINDOW_MS,
  ): string {
    const normalized: unknown = DashboardReadCache.canonicalizeAndSnap(
      payload,
      snapWindowMs,
    );

    return createHash("sha256")
      .update(JSON.stringify(normalized), "utf8")
      .digest("hex")
      .slice(0, 32);
  }

  public static snapTimestampMs(
    ms: number,
    snapWindowMs: number = DashboardReadCache.QUERY_SNAP_WINDOW_MS,
  ): number {
    if (!Number.isFinite(ms) || snapWindowMs <= 0) {
      return ms;
    }

    return Math.floor(ms / snapWindowMs) * snapWindowMs;
  }

  public static clear(): void {
    DashboardReadCache.accessCache.clear();
    DashboardReadCache.inFlightAccess.clear();
    DashboardReadCache.viewConfigCache.clear();
    DashboardReadCache.inFlightViewConfig.clear();
    DashboardReadCache.seoCache.clear();
    DashboardReadCache.inFlightSeo.clear();
    DashboardReadCache.overviewCache.clear();
    DashboardReadCache.inFlightOverview.clear();
    DashboardReadCache.queryCache.clear();
    DashboardReadCache.inFlightQuery.clear();
    DashboardReadCache.imageCache.clear();
    DashboardReadCache.inFlightImage.clear();
    DashboardReadCache.generations.clear();
  }

  private static generationKey(dashboardId: string): string {
    return `generation-${dashboardId}`;
  }

  private static snapshotToDashboard(
    snapshot: DashboardViewConfigSnapshot | null,
  ): Dashboard | null {
    if (!snapshot) {
      return null;
    }

    const dashboard: Dashboard = new Dashboard();
    dashboard._id = snapshot._id;
    if (snapshot.projectId) {
      dashboard.projectId = new ObjectID(snapshot.projectId);
    }
    dashboard.dashboardViewConfig = snapshot.dashboardViewConfig as never;
    return dashboard;
  }

  private static canonicalizeAndSnap(
    value: unknown,
    snapWindowMs: number,
  ): unknown {
    if (value === null || value === undefined) {
      return value;
    }

    if (value instanceof Date) {
      return {
        __snappedDate: DashboardReadCache.snapTimestampMs(
          value.getTime(),
          snapWindowMs,
        ),
      };
    }

    if (value instanceof ObjectID) {
      return value.toString();
    }

    if (typeof value === "string") {
      if (ISO_TIMESTAMP_PATTERN.test(value)) {
        const parsedMs: number = Date.parse(value);
        if (!Number.isNaN(parsedMs)) {
          return {
            __snappedDate: DashboardReadCache.snapTimestampMs(
              parsedMs,
              snapWindowMs,
            ),
          };
        }
      }
      return value;
    }

    if (typeof value !== "object") {
      return value;
    }

    if (Array.isArray(value)) {
      return value.map((item: unknown): unknown => {
        return DashboardReadCache.canonicalizeAndSnap(item, snapWindowMs);
      });
    }

    const record: Record<string, unknown> = value as Record<string, unknown>;

    if (record["_type"] === "DateTime" && typeof record["value"] === "string") {
      const parsedMs: number = Date.parse(record["value"]);
      if (!Number.isNaN(parsedMs)) {
        return {
          __snappedDate: DashboardReadCache.snapTimestampMs(
            parsedMs,
            snapWindowMs,
          ),
        };
      }
    }

    const sorted: Record<string, unknown> = {};
    for (const key of Object.keys(record).sort()) {
      const entry: unknown = record[key];
      if (entry === undefined || typeof entry === "function") {
        continue;
      }
      sorted[key] = DashboardReadCache.canonicalizeAndSnap(entry, snapWindowMs);
    }

    return sorted;
  }

  private static async readJsonFromRedis<T>(key: string): Promise<T | null> {
    try {
      const raw: string | null = await GlobalCache.getString(
        PUBLIC_DASHBOARD_SHARED_DATA_NAMESPACE,
        key,
      );

      if (!raw) {
        return null;
      }

      return JSON.parse(raw) as T;
    } catch (err) {
      logger.debug(`DashboardReadCache: Redis read failed`);
      logger.debug(err);
      return null;
    }
  }

  private static async writeJsonToRedis(
    key: string,
    value: unknown,
    expiresInSeconds: number,
  ): Promise<void> {
    try {
      const raw: string = JSON.stringify(value);

      if (
        Buffer.byteLength(raw, "utf8") >
        DashboardReadCache.MAX_REDIS_ENTRY_BYTES
      ) {
        return;
      }

      await GlobalCache.setString(
        PUBLIC_DASHBOARD_SHARED_DATA_NAMESPACE,
        key,
        raw,
        { expiresInSeconds },
      );
    } catch (err) {
      logger.debug(`DashboardReadCache: Redis write failed`);
      logger.debug(err);
    }
  }
}
