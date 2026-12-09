/*
 * WHICH FEATURE SETS AN APP PROCESS STARTS.
 *
 * Every tier of OneUptime's server runs the App image. APP_ROLE says which
 * tier this process is; ENABLED_FEATURES, when set, names the feature sets
 * it starts instead, whatever its role:
 *
 *   - all, the default: every feature set. The App container of Docker
 *     Compose, and the Helm chart's app pods.
 *   - ingest: telemetry and probe ingest (Telemetry).
 *   - telemetry-writer: the insert endpoint of the telemetry writer tier,
 *     which the Telemetry feature set mounts.
 *   - status-page: the status pages, their sign-in, and the API they read.
 *   - worker: the queues (#12135). Workers, Workflow and Runbook, whose
 *     consumers it runs; App/Index.ts starts the telemetry queues' consumers
 *     wherever queue workers run, whichever feature sets start. It serves
 *     only /status and the metrics KEDA scales it on, so it mounts no other
 *     routes. Before this role, the worker tier started all twelve feature
 *     sets: the API's routes, MCP's tools for every model, the frontends,
 *     the docs, and the telemetry routes with their gRPC and MQTT
 *     listeners, none of which anything reaches on a worker.
 *   - critical-worker: the critical queues alone (#12914): on-call paging,
 *     the probes' results, the telemetry monitors' evaluations, and new
 *     incidents' and alerts' follow-ups (WORKER_QUEUES,
 *     Common/Types/Queue/WorkerQueues). Workers, whose consumers it runs,
 *     and the telemetry queues' consumers App/Index.ts starts; the other
 *     queues are the workers', so a telemetry flood cannot slow paging.
 *     Like a worker, it serves only /status and the metrics KEDA scales it
 *     on.
 *
 * A role this does not know starts every feature set, as "all" does.
 *
 * App/Index.ts imports each feature set only where it starts it (#12136),
 * so a process loads only its role's feature sets: an ingest pod loads none
 * of the API, the docs, MCP or the workers' jobs.
 */

export type AppFeatureSetName =
  | "identity"
  | "notification"
  | "base-api"
  | "mcp"
  | "frontend"
  | "docs"
  | "install"
  | "api-reference"
  | "workers"
  | "telemetry"
  | "workflow"
  | "runbook";

// In the order App/Index.ts starts them.
export const APP_FEATURE_SETS: ReadonlyArray<AppFeatureSetName> = [
  "identity",
  "notification",
  "base-api",
  "mcp",
  "frontend",
  "docs",
  "install",
  "api-reference",
  "workers",
  "telemetry",
  "workflow",
  "runbook",
];

// The roles that start only some feature sets, and which.
export const APP_ROLE_FEATURE_SETS: Readonly<
  Record<string, ReadonlyArray<AppFeatureSetName>>
> = {
  ingest: ["telemetry"],
  "telemetry-writer": ["telemetry"],
  "status-page": ["frontend", "identity", "base-api"],
  worker: ["workers", "workflow", "runbook"],
  "critical-worker": ["workers"],
};

export interface AppRoleSettings {
  // APP_ROLE, trimmed and lower-cased; "all" when unset or blank.
  role: string;
  /*
   * ENABLED_FEATURES' names, trimmed and lower-cased; null when it is unset
   * or blank, and then the role decides.
   */
  enabledFeatures: ReadonlySet<string> | null;
}

export default class AppRole {
  public static read(
    env: Readonly<Record<string, string | undefined>>,
  ): AppRoleSettings {
    const role: string = (env["APP_ROLE"] || "").trim().toLowerCase();
    const enabledFeatures: string = (env["ENABLED_FEATURES"] || "").trim();

    return {
      role: role || "all",
      enabledFeatures: enabledFeatures
        ? new Set(
            enabledFeatures
              .split(",")
              .map((feature: string): string => {
                return feature.trim().toLowerCase();
              })
              .filter((feature: string): boolean => {
                return feature.length > 0;
              }),
          )
        : null,
    };
  }

  public static isFeatureSetEnabled(
    settings: AppRoleSettings,
    feature: string,
  ): boolean {
    if (settings.enabledFeatures) {
      return settings.enabledFeatures.has(feature.toLowerCase());
    }

    const featureSets: ReadonlyArray<AppFeatureSetName> | undefined =
      Object.prototype.hasOwnProperty.call(APP_ROLE_FEATURE_SETS, settings.role)
        ? APP_ROLE_FEATURE_SETS[settings.role]
        : undefined;

    if (!featureSets) {
      return true;
    }

    return featureSets.includes(feature.toLowerCase() as AppFeatureSetName);
  }

  /*
   * Whether this process runs the background jobs without the Notification
   * feature set, as a worker does: then it installs Notification's process
   * hooks itself (Notification/ProcessHooks). Its jobs send push
   * notifications in this process (PushNotificationService), and how they
   * went, which the Admin Dashboard and the sign-in pages read, is recorded
   * only through one of those hooks.
   */
  public static needsNotificationHooks(settings: AppRoleSettings): boolean {
    return (
      AppRole.isFeatureSetEnabled(settings, "workers") &&
      !AppRole.isFeatureSetEnabled(settings, "notification")
    );
  }

  /*
   * Whether this process runs the background jobs without the Runbook
   * feature set, as a critical worker does (#12914): then it installs
   * Runbook's process hooks itself (Runbook/ProcessHooks). Its jobs create
   * incidents and alerts - from the probes' results, and in a record's
   * follow-up - and a create starts the runbooks its rules name, whose
   * runs are queued only through one of those hooks.
   */
  public static needsRunbookHooks(settings: AppRoleSettings): boolean {
    return (
      AppRole.isFeatureSetEnabled(settings, "workers") &&
      !AppRole.isFeatureSetEnabled(settings, "runbook")
    );
  }

  /*
   * Whether this process runs the background jobs without the Docs feature
   * set: then it gives OneUptime AI the docs reader itself. An AI
   * investigation runs as a job, and its docs tools read this
   * installation's docs through that reader (AIDocsLibrary).
   */
  public static needsDocsReader(settings: AppRoleSettings): boolean {
    return (
      AppRole.isFeatureSetEnabled(settings, "workers") &&
      !AppRole.isFeatureSetEnabled(settings, "docs")
    );
  }

  /*
   * Whether a ClickHouse that cannot be reached at boot only warns: on the
   * roles that keep working without it - ingest, which buffers in Valkey,
   * and the status pages - and where CLICKHOUSE_CONNECT_NON_FATAL=true.
   */
  public static isClickhouseConnectNonFatal(
    settings: AppRoleSettings,
    env: Readonly<Record<string, string | undefined>>,
  ): boolean {
    return (
      env["CLICKHOUSE_CONNECT_NON_FATAL"] === "true" ||
      settings.role === "ingest" ||
      settings.role === "status-page"
    );
  }
}
