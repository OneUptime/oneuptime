import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";

/*
 * RUNNING A FAILED MIGRATION AGAIN, ON THE INSTALL IT FAILED ON (#12889).
 *
 * On Docker Compose the app migrates the database as it starts, so a
 * restart runs a failed migration again. The Helm chart runs them in a Job
 * of its own instead (migrate-job.yaml), once per helm upgrade, and tells
 * its pods not to (RUN_DATABASE_MIGRATIONS_ON_BOOT=false): restarting them
 * runs none. The Job's log holds the error, not the app's.
 *
 * So on Kubernetes, while that Job runs the migrations, OneUptime Health's
 * migration fixes name the commands that run it again: delete the Job, by
 * the label the chart gives it (app: <release>-migrate), and helm upgrade
 * the release with the values it runs, pinned to the chart of the version
 * it runs. The chart tells the app its release (HELM_RELEASE_NAME), and
 * Kubernetes its namespace (POD_NAMESPACE).
 *
 * With migrate.enabled: false the pods migrate as they start, and the fix
 * for every install (a restart) is right. A server that cannot tell how it
 * was installed is not run by the chart, which always reads as Kubernetes
 * (getServerInstallKind), so it has no Job either: it keeps that fix too.
 */
export interface InstallationHealthMigrateJob {
  // Each null when the pod was not told: a chart from before #12889.
  release: string | null;
  namespace: string | null;
}

// What a command names where the server could not say.
export const MIGRATE_JOB_UNKNOWN_VALUES: {
  release: string;
  namespace: string;
  chartVersion: string;
} = {
  release: "<release>",
  namespace: "<namespace>",
  chartVersion: "<chart version>",
};

// The install whose steps a migration finding's fix names, and its values.
export interface MigrationFixOn {
  installKind: ServerInstallKind | undefined;
  values: Record<string, string>;
}

/*
 * Kubernetes, with the release, namespace and chart version its commands
 * name, only while the chart's migrate Job runs the migrations; otherwise
 * the install's own words, with no values of their own. The chart's
 * version is the server's: a release publishes both.
 */
export const getMigrationFixOn: (data: {
  installKind: ServerInstallKind | undefined;
  migrateJob: InstallationHealthMigrateJob | null | undefined;
  version: string;
}) => MigrationFixOn = (data: {
  installKind: ServerInstallKind | undefined;
  migrateJob: InstallationHealthMigrateJob | null | undefined;
  version: string;
}): MigrationFixOn => {
  if (data.installKind !== ServerInstallKind.Kubernetes) {
    return { installKind: data.installKind, values: {} };
  }

  if (!data.migrateJob) {
    // migrate.enabled: false: a restart runs them, as the fix for both says.
    return { installKind: ServerInstallKind.Unknown, values: {} };
  }

  return {
    installKind: ServerInstallKind.Kubernetes,
    values: {
      release: data.migrateJob.release || MIGRATE_JOB_UNKNOWN_VALUES.release,
      namespace:
        data.migrateJob.namespace || MIGRATE_JOB_UNKNOWN_VALUES.namespace,
      chartVersion: data.version || MIGRATE_JOB_UNKNOWN_VALUES.chartVersion,
    },
  };
};
