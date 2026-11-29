/*
 * Memoized lazy loader for platform monitors' raw ClickHouse affected-resource
 * scans (`scanAffectedResources` in MonitorTelemetryMonitor.ts) (#11746).
 *
 * Platform telemetry monitors (Kubernetes, Proxmox, OpenStack, VMware, XCP-ng,
 * Docker Swarm, Ceph, Storage Array) used to execute a 100-row raw ClickHouse
 * scan per query on EVERY check — even when healthy and no criteria breached —
 * just to decorate incident/alert root causes with affected resources.
 *
 * The worker now registers a lazy scan callback keyed by the response object
 * (WeakMap so the response remains plain JSON-serializable with zero extra
 * fields and is garbage-collected automatically). MonitorCriteriaEvaluator /
 * MonitorResource invokes `ensureLoaded` ONLY when a breaching criteria
 * matches and needs incident/alert or non-default status decoration.
 */

export type PlatformResourceBreakdownLoaderFn = () => Promise<void>;

export default class LazyPlatformResourceBreakdownLoader {
  private static readonly loaders: WeakMap<
    object,
    PlatformResourceBreakdownLoaderFn
  > = new WeakMap<object, PlatformResourceBreakdownLoaderFn>();

  private static readonly inFlight: WeakMap<object, Promise<void>> =
    new WeakMap<object, Promise<void>>();

  public static register(
    target: object,
    loader: PlatformResourceBreakdownLoaderFn,
  ): void {
    this.loaders.set(target, loader);
    this.inFlight.delete(target);
  }

  public static hasPendingLoader(target: unknown): boolean {
    return Boolean(
      target && typeof target === "object" && this.loaders.has(target),
    );
  }

  /*
   * Invokes the registered loader at most once per response object. Concurrent
   * callers share the same in-flight promise. Never throws (errors are already
   * handled by scanAffectedResources, and a safety catch prevents a breakdown
   * scan failure from aborting monitor evaluation).
   */
  public static async ensureLoaded(target: unknown): Promise<void> {
    if (!target || typeof target !== "object") {
      return;
    }

    const existing: Promise<void> | undefined = this.inFlight.get(target);

    if (existing) {
      await existing;
      return;
    }

    const loader: PlatformResourceBreakdownLoaderFn | undefined =
      this.loaders.get(target);

    if (!loader) {
      return;
    }

    const promise: Promise<void> = (async (): Promise<void> => {
      try {
        await loader();
      } finally {
        this.loaders.delete(target);
      }
    })();

    this.inFlight.set(target, promise);
    await promise;
  }
}
