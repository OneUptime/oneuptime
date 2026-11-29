import CacheGenerations from "../../Infrastructure/CacheGenerations";
import InMemoryTTLCache from "../../Infrastructure/InMemoryTTLCache";
import Redis from "../../Infrastructure/Redis";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import ObjectID from "../../../Types/ObjectID";
import logger from "../Logger";

/*
 * Bounded L1 cache for a monitor's evaluation configuration as
 * MonitorResourceUtil.monitorResource loads it (monitorSteps, labels,
 * dependsOnMonitors, suppressAlertsWhenParentMonitorStatuses, pause flags,
 * currentMonitorStatusId, firstMeasuredAt, etc.) — eliminating repeated
 * 3-M2M-join Postgres reads on every probe / heartbeat / telemetry check
 * (#11746).
 *
 * Cross-pod consistency uses CacheGenerations (Redis Pub/Sub push
 * invalidation + polling fallback): MonitorService.onUpdateSuccess,
 * MonitorService.onDeleteSuccess, MonitorService.updateColumnsByIdWithoutHooks
 * (when touching cached columns), and MonitorService.refreshProbeStatus bump
 * the monitor's generation immediately. Entries also expire after
 * ENTRY_TTL_MS (60s) so out-of-band repairs converge quickly.
 *
 * When Redis is disconnected, nothing is cached and every call reads directly
 * from Postgres (matching ProjectStateListCache's safety contract so pods
 * never serve un-invalidatable stale config and unit tests without Redis keep
 * deterministic direct reads).
 */
export default class MonitorEvaluationConfigCache {
  public static readonly ENTRY_TTL_MS: number = 60 * 1000;

  public static readonly GENERATION_TTL_SECONDS: number = 24 * 60 * 60;

  public static readonly MAX_ENTRIES: number = 50_000;

  public static readonly NAMESPACE: string =
    "monitor-evaluation-config-generation";

  /*
   * Columns whose writes MUST invalidate the cached evaluation config when
   * written through updateColumnsByIdWithoutHooks (which bypasses
   * onUpdateSuccess). High-churn runtime heartbeat columns (e.g.
   * incomingRequestMonitorHeartbeatCheckedAt, serverMonitorRequestReceivedAt,
   * telemetryMonitorNextMonitorAt) are intentionally excluded so steady-state
   * ticks never thrash the cache.
   */
  public static readonly CACHED_EVALUATION_COLUMNS: ReadonlySet<string> =
    new Set<string>([
      "monitorSteps",
      "monitorType",
      "projectId",
      "name",
      "minimumProbeAgreement",
      "keepResponseContent",
      "monitoringInterval",
      "customFields",
      "currentMonitorStatusId",
      "currentMonitorStatus",
      "firstMeasuredAt",
      "disableActiveMonitoring",
      "disableActiveMonitoringBecauseOfManualIncident",
      "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
      "isAllProbesDisconnectedFromThisMonitor",
      "isNoProbeEnabledOnThisMonitor",
      "isOwnerNotifiedOfResourceCreation",
      "incomingRequestSecretKey",
      "serverMonitorSecretKey",
      "labels",
      "dependsOnMonitors",
      "suppressAlertsWhenParentMonitorStatuses",
    ]);

  private static readonly generations: CacheGenerations = new CacheGenerations({
    namespace: MonitorEvaluationConfigCache.NAMESPACE,
    ttlSeconds: MonitorEvaluationConfigCache.GENERATION_TTL_SECONDS,
    maxKeys: MonitorEvaluationConfigCache.MAX_ENTRIES,
    description: "monitor evaluation config",
  });

  // Cached Monitor (or null when missing), keyed by `<monitorId>:<scope>:<generation>`.
  private static readonly entries: InMemoryTTLCache<Promise<Monitor | null>> =
    new InMemoryTTLCache<Promise<Monitor | null>>(
      MonitorEvaluationConfigCache.MAX_ENTRIES,
    );

  /*
   * Returns a fresh shallow clone of the cached Monitor (or null if missing),
   * or invokes `read()` on cache miss / when Redis is not connected.
   */
  public static async getOrLoad(input: {
    monitorId: ObjectID;
    scopeKey?: string | undefined;
    read: () => Promise<Monitor | null>;
  }): Promise<Monitor | null> {
    if (!Redis.isConnected()) {
      return await input.read();
    }

    const idKey: string = MonitorEvaluationConfigCache.normalizeId(
      input.monitorId,
    );
    const generation: string = await this.generations.get(idKey);

    if (!CacheGenerations.isSharedGeneration(generation)) {
      return await input.read();
    }

    const scope: string = input.scopeKey || "base";
    const cacheKey: string = `${idKey}:${scope}:${generation}`;

    let pending: Promise<Monitor | null> | undefined =
      this.entries.get(cacheKey);

    if (!pending) {
      pending = input.read();
      this.entries.set(cacheKey, pending, this.ENTRY_TTL_MS);

      pending.catch((): void => {
        if (this.entries.get(cacheKey) === pending) {
          this.entries.delete(cacheKey);
        }
      });
    }

    const loaded: Monitor | null = await pending;

    if (!loaded) {
      /*
       * Do not cache negative misses for a full 60s if a monitor is being
       * created/replicated; drop null entries immediately so a subsequent
       * check can see the row once committed.
       */
      if (this.entries.get(cacheKey) === pending) {
        this.entries.delete(cacheKey);
      }
      return null;
    }

    return MonitorEvaluationConfigCache.cloneMonitor(loaded);
  }

  /*
   * Invalidates cached evaluation config for the given monitor IDs across all
   * pods via CacheGenerations. Never throws.
   */
  public static async invalidateMonitors(
    monitorIds: Array<ObjectID | string | null | undefined>,
  ): Promise<void> {
    const keys: Array<string> = Array.from(
      new Set(
        monitorIds
          .map((id: ObjectID | string | null | undefined): string => {
            return id ? MonitorEvaluationConfigCache.normalizeId(id) : "";
          })
          .filter((key: string): boolean => {
            return key.length > 0;
          }),
      ),
    );

    if (keys.length === 0) {
      return;
    }

    for (const key of keys) {
      this.entries.deleteByPrefix(`${key}:`);
    }

    try {
      await this.generations.bump(keys);
    } catch (err) {
      logger.error(err);
    }
  }

  public static async invalidateMonitor(
    monitorId: ObjectID | string | null | undefined,
  ): Promise<void> {
    await this.invalidateMonitors([monitorId]);
  }

  /*
   * Whether a partial column write (via updateColumnsByIdWithoutHooks) touches
   * any column held in the evaluation config cache.
   */
  public static touchesCachedColumn(data: Record<string, unknown>): boolean {
    for (const key of Object.keys(data)) {
      if (this.CACHED_EVALUATION_COLUMNS.has(key)) {
        return true;
      }
    }

    return false;
  }

  // Drops every entry and remembered generation in this process. For tests.
  public static clear(): void {
    this.generations.clear();
    this.entries.clear();
  }

  private static normalizeId(id: ObjectID | string): string {
    return id.toString().trim().toLowerCase();
  }

  /*
   * Shallow clone preserving the Monitor prototype and copying top-level
   * relation arrays so evaluation mutations (e.g. currentMonitorStatusId or
   * firstMeasuredAt) never leak into the shared cached instance.
   */
  private static cloneMonitor(source: Monitor): Monitor {
    const copy: Monitor = Object.assign(new Monitor(), source);

    if (Array.isArray(source.labels)) {
      copy.labels = [...source.labels];
    }

    if (Array.isArray(source.dependsOnMonitors)) {
      copy.dependsOnMonitors = [...source.dependsOnMonitors];
    }

    if (Array.isArray(source.suppressAlertsWhenParentMonitorStatuses)) {
      copy.suppressAlertsWhenParentMonitorStatuses = [
        ...source.suppressAlertsWhenParentMonitorStatuses,
      ];
    }

    return copy;
  }
}
