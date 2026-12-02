import GlobalCache from "../../Infrastructure/GlobalCache";
import InMemoryTTLCache from "../../Infrastructure/InMemoryTTLCache";
import DashboardDomainService from "../../Services/DashboardDomainService";
import FormDomainService from "../../Services/FormDomainService";
import StatusPageDomainService from "../../Services/StatusPageDomainService";
import Domain from "../../Types/Domain";
import logger from "../Logger";
import DashboardDomain from "../../../Models/DatabaseModels/DashboardDomain";
import StatusPageDomain from "../../../Models/DatabaseModels/StatusPageDomain";
import HostAddressUtil from "../../../Utils/HostAddressUtil";

/*
 * Resolves a custom-domain hostname to what it serves on this installation -
 * a public dashboard, a form, a verified status page, or none - and caches
 * the outcome in two tiers:
 *
 *   - L1: per-process bounded InMemoryTTLCache (60s TTL, 10,000 entries)
 *   - L2: shared Redis via GlobalCache (60s TTL) with single-flight coalescing
 *
 * Negative results ("none") are cached for the same TTL so unknown or
 * unverified custom hostnames cannot force repeated Postgres lookups on every
 * HTML request. Invalidated whenever a DashboardDomain, FormDomain, or
 * StatusPageDomain is created, updated, or deleted.
 *
 * Lookup errors fail open without poisoning the cache: a transient database
 * blip returns { kind: "none", id: null } so traffic falls through to the
 * status page renderer as before, and retries on the next request.
 */

export type CustomDomainResolutionKind =
  | "statusPage"
  | "dashboard"
  | "form"
  | "none";

export interface CustomDomainResolution {
  kind: CustomDomainResolutionKind;
  id: string | null;
}

const VALID_KINDS: ReadonlySet<string> = new Set<string>([
  "statusPage",
  "dashboard",
  "form",
  "none",
]);

export default class CustomDomainResolutionCache {
  public static readonly TTL_MS: number = 60_000;
  public static readonly TTL_SECONDS: number = 60;
  public static readonly MAX_ENTRIES: number = 10_000;
  public static readonly REDIS_NAMESPACE: string = "custom-domain-resolution";

  private static localCache: InMemoryTTLCache<CustomDomainResolution> =
    new InMemoryTTLCache<CustomDomainResolution>(
      CustomDomainResolutionCache.MAX_ENTRIES,
    );

  private static inFlight: Map<string, Promise<CustomDomainResolution>> =
    new Map();

  public static normalizeHostname(hostname: string | null | undefined): string {
    if (!hostname) {
      return "";
    }

    return HostAddressUtil.stripPort(hostname)
      .trim()
      .toLowerCase()
      .replace(/\.$/, "");
  }

  public static async resolve(
    hostname: string | null | undefined,
  ): Promise<CustomDomainResolution> {
    const normalized: string =
      CustomDomainResolutionCache.normalizeHostname(hostname);

    if (!normalized) {
      return { kind: "none", id: null };
    }

    const cached: CustomDomainResolution | undefined =
      CustomDomainResolutionCache.localCache.get(normalized);

    if (cached) {
      return cached;
    }

    const existing: Promise<CustomDomainResolution> | undefined =
      CustomDomainResolutionCache.inFlight.get(normalized);

    if (existing) {
      return await existing;
    }

    const pending: Promise<CustomDomainResolution> =
      CustomDomainResolutionCache.loadAndCache(normalized);

    CustomDomainResolutionCache.inFlight.set(normalized, pending);

    try {
      return await pending;
    } finally {
      if (CustomDomainResolutionCache.inFlight.get(normalized) === pending) {
        CustomDomainResolutionCache.inFlight.delete(normalized);
      }
    }
  }

  public static async isDashboardDomain(
    hostname: string | null | undefined,
  ): Promise<boolean> {
    const resolution: CustomDomainResolution =
      await CustomDomainResolutionCache.resolve(hostname);

    return resolution.kind === "dashboard";
  }

  public static async isFormDomain(
    hostname: string | null | undefined,
  ): Promise<boolean> {
    const resolution: CustomDomainResolution =
      await CustomDomainResolutionCache.resolve(hostname);

    return resolution.kind === "form";
  }

  public static async invalidate(
    hostname: string | null | undefined,
  ): Promise<void> {
    const normalized: string =
      CustomDomainResolutionCache.normalizeHostname(hostname);

    if (!normalized) {
      return;
    }

    CustomDomainResolutionCache.localCache.delete(normalized);
    CustomDomainResolutionCache.inFlight.delete(normalized);

    try {
      await GlobalCache.deleteKey(
        CustomDomainResolutionCache.REDIS_NAMESPACE,
        normalized,
      );
    } catch (err) {
      logger.debug(
        `CustomDomainResolutionCache: failed to delete Redis entry for ${normalized}`,
      );
      logger.debug(err);
    }
  }

  public static clear(): void {
    CustomDomainResolutionCache.localCache.clear();
    CustomDomainResolutionCache.inFlight.clear();
  }

  private static async loadAndCache(
    normalized: string,
  ): Promise<CustomDomainResolution> {
    const fromRedis: CustomDomainResolution | null =
      await CustomDomainResolutionCache.readFromRedis(normalized);

    if (fromRedis) {
      CustomDomainResolutionCache.localCache.set(
        normalized,
        fromRedis,
        CustomDomainResolutionCache.TTL_MS,
      );
      return fromRedis;
    }

    const loaded: {
      resolution: CustomDomainResolution;
      cacheable: boolean;
    } = await CustomDomainResolutionCache.queryDatabase(normalized);

    if (loaded.cacheable) {
      CustomDomainResolutionCache.localCache.set(
        normalized,
        loaded.resolution,
        CustomDomainResolutionCache.TTL_MS,
      );
      void CustomDomainResolutionCache.writeToRedis(
        normalized,
        loaded.resolution,
      );
    }

    return loaded.resolution;
  }

  private static async queryDatabase(normalized: string): Promise<{
    resolution: CustomDomainResolution;
    cacheable: boolean;
  }> {
    /*
     * Precedence matches Frontend/Index.ts:
     *   1. DashboardDomain
     *   2. FormDomain
     *   3. StatusPageDomain (verified)
     *   4. None
     */
    try {
      const dashboardDomain: DashboardDomain | null =
        await DashboardDomainService.findOneBy({
          query: {
            fullDomain: normalized,
          },
          select: {
            _id: true,
            dashboardId: true,
          },
          props: {
            isRoot: true,
          },
        });

      if (dashboardDomain) {
        return {
          resolution: {
            kind: "dashboard",
            id: dashboardDomain.dashboardId?.toString() || null,
          },
          cacheable: true,
        };
      }
    } catch (err) {
      logger.error("Error checking if domain is a dashboard domain:", {
        service: "frontend",
      });
      logger.error(err, { service: "frontend" });
      return {
        resolution: { kind: "none", id: null },
        cacheable: false,
      };
    }

    if (Domain.isValidDomain(normalized)) {
      try {
        const isForm: boolean =
          await FormDomainService.isFormDomain(normalized);

        if (isForm) {
          return {
            resolution: { kind: "form", id: null },
            cacheable: true,
          };
        }
      } catch (err) {
        logger.error("Error checking if domain is a form domain:", {
          service: "frontend",
        });
        logger.error(err, { service: "frontend" });
        return {
          resolution: { kind: "none", id: null },
          cacheable: false,
        };
      }
    }

    try {
      const statusPageDomain: StatusPageDomain | null =
        await StatusPageDomainService.findOneBy({
          query: {
            fullDomain: normalized,
            domain: {
              isVerified: true,
            } as any,
          },
          select: {
            _id: true,
            statusPageId: true,
          },
          props: {
            isRoot: true,
          },
        });

      if (statusPageDomain) {
        return {
          resolution: {
            kind: "statusPage",
            id: statusPageDomain.statusPageId?.toString() || null,
          },
          cacheable: true,
        };
      }
    } catch (err) {
      logger.debug(
        `CustomDomainResolutionCache: status page domain lookup failed for ${normalized}`,
      );
      logger.debug(err);
      return {
        resolution: { kind: "none", id: null },
        cacheable: false,
      };
    }

    return {
      resolution: { kind: "none", id: null },
      cacheable: true,
    };
  }

  private static async readFromRedis(
    normalized: string,
  ): Promise<CustomDomainResolution | null> {
    try {
      const raw: string | null = await GlobalCache.getString(
        CustomDomainResolutionCache.REDIS_NAMESPACE,
        normalized,
      );

      if (!raw) {
        return null;
      }

      const parsed: unknown = JSON.parse(raw);

      if (
        !parsed ||
        typeof parsed !== "object" ||
        Array.isArray(parsed) ||
        typeof (parsed as { kind?: unknown }).kind !== "string" ||
        !VALID_KINDS.has((parsed as { kind: string }).kind)
      ) {
        return null;
      }

      const kind: CustomDomainResolutionKind = (
        parsed as { kind: CustomDomainResolutionKind }
      ).kind;
      const rawId: unknown = (parsed as { id?: unknown }).id;
      const id: string | null = typeof rawId === "string" ? rawId : null;

      return { kind, id };
    } catch (err) {
      logger.debug(
        `CustomDomainResolutionCache: Redis read failed for ${normalized}`,
      );
      logger.debug(err);
      return null;
    }
  }

  private static async writeToRedis(
    normalized: string,
    resolution: CustomDomainResolution,
  ): Promise<void> {
    try {
      await GlobalCache.setString(
        CustomDomainResolutionCache.REDIS_NAMESPACE,
        normalized,
        JSON.stringify(resolution),
        { expiresInSeconds: CustomDomainResolutionCache.TTL_SECONDS },
      );
    } catch (err) {
      logger.debug(
        `CustomDomainResolutionCache: Redis write failed for ${normalized}`,
      );
      logger.debug(err);
    }
  }
}
