import BadRequestException from "../../Types/Exception/BadRequestException";
import InMemoryTTLCache from "../Infrastructure/InMemoryTTLCache";
import LocalCache from "../Infrastructure/LocalCache";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
} from "../Utils/Express";
import GracefulShutdown from "../Utils/GracefulShutdown";
import logger, { getLogAttributesFromRequest } from "../Utils/Logger";
import ProcessLiveness from "../Utils/ProcessLiveness";
import Response from "../Utils/Response";
import Telemetry, { TelemetryCounter } from "../Utils/Telemetry";
import Exception from "../../Types/Exception/Exception";
import ServerException from "../../Types/Exception/ServerException";
import ServiceUnavailableException from "../../Types/Exception/ServiceUnavailableException";

/**
 * The checks behind the Kubernetes probes. The Helm chart points the
 * readinessProbe at /status/ready, and the livenessProbe and startupProbe at
 * /status/live. A check fails its probe by throwing.
 */
export interface StatusAPIOptions {
  /**
   * Readiness: can this pod serve its traffic right now? Check the datastores
   * the service needs for almost every request
   * (InfrastructureStatus.checkStatusWithRetry) and throw while one is
   * unreachable. Kubernetes then stops routing to the pod until the
   * datastore is back, and a rolling update does not replace working pods
   * with ones that cannot reach it.
   *
   * Leave out a datastore only some routes read, as the App leaves out
   * ClickHouse. Every pod shares it, so when it is away it is away for all
   * of them: readiness then takes every pod out of the Service at once, with
   * none left to route to, and the routes that never read it go down with
   * the ones that do. Those routes fail on their own instead, and the pod
   * keeps serving the rest.
   */
  readyCheck: () => Promise<void>;
  /**
   * Liveness: is this process still up and answering HTTP? It must not depend
   * on Postgres, Valkey or ClickHouse. A failed liveness probe restarts the
   * container, and a restart cannot fix a datastore. In an outage every pod
   * would fail together and restart together, then crash-loop, because the App
   * exits on boot when it cannot connect. The crash-loop backoff keeps pods
   * down for up to five minutes after the datastore is back. The clients
   * reconnect on their own, so a pod that lost a datastore needs no restart,
   * and readiness keeps traffic away from it in the meantime.
   *
   * StatusAPI fails liveness itself for a state of the process that only a
   * restart ends (ProcessLiveness).
   */
  liveCheck: () => Promise<void>;
  globalCacheCheck?: (() => Promise<void>) | undefined;
  analyticsDatabaseCheck?: (() => Promise<void>) | undefined;
  databaseCheck?: (() => Promise<void>) | undefined;
  /**
   * Hard ceiling (ms) for `/status/ready` so a hanging readiness check always
   * returns an error and caches the failure before Kubernetes kills the probe.
   * Defaults to StatusAPI.DEFAULT_READY_CHECK_TIMEOUT_MS (3500ms).
   */
  readyCheckTimeoutMs?: number | undefined;
}

/**
 * Result of a recently executed health check, cached for HEALTH_CHECK_CACHE_TTL_MS.
 * We cache both success AND failure: caching failure protects an already
 * unhealthy backend from being hammered by retry traffic during an outage. The
 * 5s TTL is short enough that k8s probe semantics (default 10s interval,
 * failureThreshold 3 → ~30s to unready) are essentially unchanged.
 */
type CachedHealthCheckResult = { ok: true } | { ok: false; error: Error };

export default class StatusAPI {
  /**
   * Cache of recent health check results, keyed by check name. Each entry
   * lives for HEALTH_CHECK_CACHE_TTL_MS. Bounded to a small max size — there
   * are only ~5 distinct check names in this API.
   */
  private static checkResultCache: InMemoryTTLCache<CachedHealthCheckResult> =
    new InMemoryTTLCache<CachedHealthCheckResult>(64);

  /**
   * In-flight check promises keyed by check name. When a cache miss occurs
   * and multiple concurrent requests arrive, they all attach to the same
   * promise instead of each triggering their own DB query. The entry is
   * cleared as soon as the check settles.
   */
  private static inflightChecks: Map<string, Promise<void>> = new Map();

  /**
   * Cache TTL for health-check results. Chosen so that:
   *   - Two-thirds of typical k8s probes (default periodSeconds=10) hit
   *     the cache, removing constant DB load from liveness/readiness traffic.
   *   - Time-to-detect for a failing dependency only grows by ≤5s, which is
   *     well within the failureThreshold window k8s probes already tolerate.
   */
  private static readonly HEALTH_CHECK_CACHE_TTL_MS: number = 5000;

  /**
   * Default upper bound for `/status/ready` checks (ms). Kept strictly below
   * Kubernetes's default `readinessProbe.timeoutSeconds` (5s) so a hanging
   * readiness check fails cleanly and populates the failure cache before the
   * kubelet times out the probe.
   */
  public static readonly DEFAULT_READY_CHECK_TIMEOUT_MS: number = 3500;

  private static async runWithTimeout(
    checkFn: () => Promise<void>,
    timeoutMs: number,
    timeoutMessage: string,
  ): Promise<void> {
    let timer: ReturnType<typeof setTimeout> | null = null;
    const checkPromise: Promise<void> = Promise.resolve().then(() => {
      return checkFn();
    });

    // Avoid unhandled rejections if checkFn settles after the timeout wins.
    checkPromise.catch(() => {
      return undefined;
    });

    const timeoutPromise: Promise<never> = new Promise<never>(
      (_resolve: (value: never) => void, reject: (reason: Error) => void) => {
        timer = setTimeout(() => {
          reject(new ServiceUnavailableException(timeoutMessage));
        }, timeoutMs);

        if (
          timer &&
          typeof (timer as { unref?: () => void }).unref === "function"
        ) {
          (timer as { unref: () => void }).unref();
        }
      },
    );

    try {
      await Promise.race([checkPromise, timeoutPromise]);
    } finally {
      if (timer !== null) {
        clearTimeout(timer);
      }
    }
  }

  /**
   * Runs `checkFn` with two layers of protection:
   *   1. TTL cache — if the same check ran in the last HEALTH_CHECK_CACHE_TTL_MS
   *      ms, reuse its result (success or failure) without re-running.
   *   2. Single-flight — if a check is already in flight, concurrent callers
   *      await the same promise instead of starting their own.
   *
   * On cache hit this is effectively free; on cache miss we run the check
   * exactly once regardless of how many requests arrived concurrently.
   */
  private static async runCachedCheck(
    checkName: string,
    checkFn: () => Promise<void>,
  ): Promise<void> {
    const cached: CachedHealthCheckResult | undefined =
      this.checkResultCache.get(checkName);
    if (cached) {
      if (cached.ok) {
        return;
      }
      throw cached.error;
    }

    let inflight: Promise<void> | undefined =
      this.inflightChecks.get(checkName);
    if (!inflight) {
      inflight = (async (): Promise<void> => {
        try {
          await checkFn();
          if (checkName === "ready" && GracefulShutdown.isInProgress()) {
            this.checkResultCache.delete("ready");
            throw new ServiceUnavailableException("Server is shutting down.");
          }
          this.checkResultCache.set(
            checkName,
            { ok: true },
            this.HEALTH_CHECK_CACHE_TTL_MS,
          );
        } catch (e) {
          const error: Error = e instanceof Error ? e : new Error(String(e));
          if (checkName === "ready" && GracefulShutdown.isInProgress()) {
            this.checkResultCache.delete("ready");
          } else {
            this.checkResultCache.set(
              checkName,
              { ok: false, error },
              this.HEALTH_CHECK_CACHE_TTL_MS,
            );
          }
          throw error;
        } finally {
          this.inflightChecks.delete(checkName);
        }
      })();
      this.inflightChecks.set(checkName, inflight);
    }

    await inflight;
  }

  public static init(options: StatusAPIOptions): ExpressRouter {
    const statusCheckSuccessCounter: TelemetryCounter = Telemetry.getCounter({
      name: "status.check.success",
      description: "Status check success counter",
      unit: "1",
    });

    const statusReadySuccess: TelemetryCounter = Telemetry.getCounter({
      name: "status.ready.success",
      description: "Ready check success counter",
      unit: "1",
    });

    const statusLiveSuccess: TelemetryCounter = Telemetry.getCounter({
      name: "status.live.success",
      description: "Live check success counter",
      unit: "1",
    });

    const statusReadyFailed: TelemetryCounter = Telemetry.getCounter({
      name: "status.ready.failed",
      description: "Ready check failure counter",
      unit: "1",
    });

    const statusLiveFailed: TelemetryCounter = Telemetry.getCounter({
      name: "status.live.failed",
      description: "Live check failure counter",
      unit: "1",
    });

    const statusDependencyCheckCounter: TelemetryCounter = Telemetry.getCounter(
      {
        name: "status.dependency.check.count",
        description:
          "Number of datastore dependency health checks handled (/status/database, /status/analytics-database, /status/global-cache), partitioned by dependency and outcome.",
        unit: "1",
      },
    );

    const router: ExpressRouter = Express.getRouter();

    /*
     * Proactively invalidate any cached readiness success the instant SIGTERM
     * / SIGINT arrives so kube-proxy and load balancers drain traffic without
     * waiting out the 5s health-check cache TTL.
     */
    if (typeof GracefulShutdown.whenStarted === "function") {
      void GracefulShutdown.whenStarted().then(() => {
        this.checkResultCache.delete("ready");
      });
    }

    router.get("/app-name", (_req: ExpressRequest, res: ExpressResponse) => {
      res.send({ app: LocalCache.getString("app", "name") });
    });

    // General status
    router.get("/status", (req: ExpressRequest, res: ExpressResponse) => {
      statusCheckSuccessCounter.add(1);

      logger.debug("Status check: ok", getLogAttributesFromRequest(req as any));

      Response.sendJsonObjectResponse(req, res, {
        status: "ok",
      });
    });

    // Healthy probe
    router.get("/status/ready", (req: ExpressRequest, res: ExpressResponse) => {
      return this.handleReadyCheck(
        options,
        statusReadySuccess,
        statusReadyFailed,
        req,
        res,
      );
    });

    // Liveness probe
    router.get("/status/live", (req: ExpressRequest, res: ExpressResponse) => {
      return this.handleLiveCheck(
        options,
        statusLiveSuccess,
        statusLiveFailed,
        req,
        res,
      );
    });

    // Global cache check
    router.get(
      "/status/global-cache",
      (req: ExpressRequest, res: ExpressResponse) => {
        return this.handleGlobalCacheCheck(
          options,
          statusDependencyCheckCounter,
          req,
          res,
        );
      },
    );

    // Analytics database check
    router.get(
      "/status/analytics-database",
      (req: ExpressRequest, res: ExpressResponse) => {
        return this.handleAnalyticsDatabaseCheck(
          options,
          statusDependencyCheckCounter,
          req,
          res,
        );
      },
    );

    // Database check
    router.get(
      "/status/database",
      (req: ExpressRequest, res: ExpressResponse) => {
        return this.handleDatabaseCheck(
          options,
          statusDependencyCheckCounter,
          req,
          res,
        );
      },
    );

    return router;
  }

  /*
   * Logs what a failed check threw when the probe's answer does not. A probe
   * answers with an Exception as it is, and Response.sendErrorResponse logs
   * it: at error, or as a client's refusal. The ready and live checks logged
   * it here as well, so every failed probe wrote its error twice.
   *
   * Anything that isn't an Exception is answered with a ServerException of
   * the route's own, so this line is the only record of the cause.
   */
  private static logWhatTheAnswerDoesNot(
    e: unknown,
    req: ExpressRequest,
  ): void {
    if (e instanceof Exception) {
      return;
    }

    logger.error(e, getLogAttributesFromRequest(req as any));
  }

  private static async handleReadyCheck(
    options: StatusAPIOptions,
    statusReadySuccess: TelemetryCounter,
    statusReadyFailed: TelemetryCounter,
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    try {
      /*
       * Fail readiness immediately with 503 once graceful shutdown starts,
       * bypassing and invalidating the 5s result cache so kube-proxy and load
       * balancers stop routing new traffic right away on SIGTERM.
       */
      if (GracefulShutdown.isInProgress()) {
        this.checkResultCache.delete("ready");
        throw new ServiceUnavailableException("Server is shutting down.");
      }

      const readyTimeoutMs: number = Math.max(
        1,
        options.readyCheckTimeoutMs ?? this.DEFAULT_READY_CHECK_TIMEOUT_MS,
      );

      /*
       * Cached for HEALTH_CHECK_CACHE_TTL_MS so k8s probe traffic does not
       * hammer the underlying check on every request, and bounded by
       * readyTimeoutMs so a hanging check always answers and caches its
       * failure before Kubernetes times out the probe.
       */
      await this.runCachedCheck("ready", () => {
        return this.runWithTimeout(
          options.readyCheck,
          readyTimeoutMs,
          "Readiness check timed out.",
        );
      });

      if (GracefulShutdown.isInProgress()) {
        this.checkResultCache.delete("ready");
        throw new ServiceUnavailableException("Server is shutting down.");
      }

      logger.debug("Ready check: ok", getLogAttributesFromRequest(req as any));
      statusReadySuccess.add(1);

      Response.sendJsonObjectResponse(req, res, {
        status: "ok",
      });
    } catch (e) {
      logger.error(
        "Ready check: failed",
        getLogAttributesFromRequest(req as any),
      );
      StatusAPI.logWhatTheAnswerDoesNot(e, req);

      statusReadyFailed.add(1);
      Response.sendErrorResponse(
        req,
        res,
        e instanceof Exception ? e : new ServerException("Server is not ready"),
      );
    }
  }

  private static async handleLiveCheck(
    options: StatusAPIOptions,
    statusLiveSuccess: TelemetryCounter,
    statusLiveFailed: TelemetryCounter,
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    try {
      /*
       * A state of the process itself that only a restart ends: an exit
       * after an uncaught exception that did not end it, a queue worker
       * that stopped taking jobs (ProcessLiveness, #12922). Never a datastore.
       */
      const whyNotLive: string | null = ProcessLiveness.whyNotLive();

      if (whyNotLive) {
        throw new ServerException(`Server is not live: ${whyNotLive}.`);
      }

      // Cached for HEALTH_CHECK_CACHE_TTL_MS — see runCachedCheck for rationale.
      await this.runCachedCheck("live", options.liveCheck);
      logger.debug("Live check: ok", getLogAttributesFromRequest(req as any));
      statusLiveSuccess.add(1);

      Response.sendJsonObjectResponse(req, res, {
        status: "ok",
      });
    } catch (e) {
      logger.error(
        "Live check: failed",
        getLogAttributesFromRequest(req as any),
      );
      StatusAPI.logWhatTheAnswerDoesNot(e, req);
      statusLiveFailed.add(1);
      Response.sendErrorResponse(
        req,
        res,
        e instanceof Exception ? e : new ServerException("Server is not live"),
      );
    }
  }

  private static async handleGlobalCacheCheck(
    options: StatusAPIOptions,
    dependencyCheckCounter: TelemetryCounter,
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    try {
      logger.debug(
        "Global cache check",
        getLogAttributesFromRequest(req as any),
      );
      if (options.globalCacheCheck) {
        // Cached — see runCachedCheck for rationale.
        await this.runCachedCheck("global-cache", options.globalCacheCheck);
      } else {
        throw new BadRequestException("Global cache check not implemented");
      }
      logger.debug(
        "Global cache check: ok",
        getLogAttributesFromRequest(req as any),
      );
      dependencyCheckCounter.add(1, {
        dependency: "global_cache",
        outcome: "success",
      });

      Response.sendJsonObjectResponse(req, res, {
        status: "ok",
      });
    } catch (e) {
      dependencyCheckCounter.add(1, {
        dependency: "global_cache",
        outcome: "failure",
      });
      StatusAPI.logWhatTheAnswerDoesNot(e, req);
      Response.sendErrorResponse(
        req,
        res,
        e instanceof Exception
          ? e
          : new ServerException("Global cache is not ready"),
      );
    }
  }

  private static async handleAnalyticsDatabaseCheck(
    options: StatusAPIOptions,
    dependencyCheckCounter: TelemetryCounter,
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    try {
      logger.debug(
        "Analytics database check",
        getLogAttributesFromRequest(req as any),
      );
      if (options.analyticsDatabaseCheck) {
        // Cached — see runCachedCheck for rationale.
        await this.runCachedCheck(
          "analytics-database",
          options.analyticsDatabaseCheck,
        );
      } else {
        throw new BadRequestException(
          "Analytics database check not implemented",
        );
      }
      logger.debug(
        "Analytics database check: ok",
        getLogAttributesFromRequest(req as any),
      );
      dependencyCheckCounter.add(1, {
        dependency: "analytics_database",
        outcome: "success",
      });

      Response.sendJsonObjectResponse(req, res, {
        status: "ok",
      });
    } catch (e) {
      dependencyCheckCounter.add(1, {
        dependency: "analytics_database",
        outcome: "failure",
      });
      StatusAPI.logWhatTheAnswerDoesNot(e, req);
      Response.sendErrorResponse(
        req,
        res,
        e instanceof Exception
          ? e
          : new ServerException("Analytics database is not ready"),
      );
    }
  }

  private static async handleDatabaseCheck(
    options: StatusAPIOptions,
    dependencyCheckCounter: TelemetryCounter,
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    try {
      logger.debug("Database check", getLogAttributesFromRequest(req as any));

      if (options.databaseCheck) {
        // Cached — see runCachedCheck for rationale.
        await this.runCachedCheck("database", options.databaseCheck);
      } else {
        throw new BadRequestException("Database check not implemented");
      }

      logger.debug(
        "Database check: ok",
        getLogAttributesFromRequest(req as any),
      );
      dependencyCheckCounter.add(1, {
        dependency: "database",
        outcome: "success",
      });

      Response.sendJsonObjectResponse(req, res, {
        status: "ok",
      });
    } catch (e) {
      dependencyCheckCounter.add(1, {
        dependency: "database",
        outcome: "failure",
      });
      StatusAPI.logWhatTheAnswerDoesNot(e, req);
      Response.sendErrorResponse(
        req,
        res,
        e instanceof Exception
          ? e
          : new ServerException("Database is not ready"),
      );
    }
  }
}
