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

type BreakdownTarget = Record<string, unknown>;

export default class LazyPlatformResourceBreakdownLoader {
  private static readonly loaders: WeakMap<
    BreakdownTarget,
    PlatformResourceBreakdownLoaderFn
  > = new WeakMap<BreakdownTarget, PlatformResourceBreakdownLoaderFn>();

  private static readonly inFlight: WeakMap<BreakdownTarget, Promise<void>> =
    new WeakMap<BreakdownTarget, Promise<void>>();

  private static asTarget(target: unknown): BreakdownTarget | undefined {
    if (!target || typeof target !== "object") {
      return undefined;
    }

    return target as BreakdownTarget;
  }

  public static register(
    target: unknown,
    loader: PlatformResourceBreakdownLoaderFn,
  ): void {
    const key: BreakdownTarget | undefined = this.asTarget(target);

    if (!key) {
      return;
    }

    this.loaders.set(key, loader);
    this.inFlight.delete(key);
  }

  public static hasPendingLoader(target: unknown): boolean {
    const key: BreakdownTarget | undefined = this.asTarget(target);
    return Boolean(key && this.loaders.has(key));
  }

  /*
   * Invokes the registered loader at most once per response object. Concurrent
   * callers share the same in-flight promise. Never throws (errors are already
   * handled by scanAffectedResources, and a safety catch prevents a breakdown
   * scan failure from aborting monitor evaluation).
   */
  public static async ensureLoaded(target: unknown): Promise<void> {
    const key: BreakdownTarget | undefined = this.asTarget(target);

    if (!key) {
      return;
    }

    const existing: Promise<void> | undefined = this.inFlight.get(key);

    if (existing) {
      await existing;
      return;
    }

    const loader: PlatformResourceBreakdownLoaderFn | undefined =
      this.loaders.get(key);

    if (!loader) {
      return;
    }

    const promise: Promise<void> = (async (): Promise<void> => {
      try {
        await loader();
      } finally {
        this.loaders.delete(key);
      }
    })();

    this.inFlight.set(key, promise);
    await promise;
  }
}
