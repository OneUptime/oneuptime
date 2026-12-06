import Dictionary from "../../../Types/Dictionary";
import { InstallationHealthMigrateJob } from "../../../Types/InstallationHealth/MigrateJob";

/*
 * WHETHER THE HELM CHART'S MIGRATE JOB RUNS THIS SERVER'S MIGRATIONS
 * (#12889, Types/InstallationHealth/MigrateJob).
 *
 * The chart tells its runtime pods not to migrate as they start
 * (RUN_DATABASE_MIGRATIONS_ON_BOOT=false, read as EnvironmentConfig's
 * RunDatabaseMigrationsOnBoot) while its Job runs them, and the app pods
 * its release (HELM_RELEASE_NAME). Kubernetes gives each pod its namespace
 * (POD_NAMESPACE).
 */

export const HELM_RELEASE_NAME_ENVIRONMENT_KEY: string = "HELM_RELEASE_NAME";

/*
 * A release or namespace name as Kubernetes allows it (lower case letters,
 * digits, '-' and '.'): it goes into commands an admin copies, so anything
 * else is left out.
 */
const KUBERNETES_NAME: RegExp = /^[a-z0-9]([-a-z0-9.]{0,251}[a-z0-9])?$/;

// The capacity plan's helm upgrade names the release and namespace too (#12915).
export const readKubernetesName: (
  value: string | undefined,
) => string | null = (value: string | undefined): string | null => {
  const name: string = (value || "").trim();

  return KUBERNETES_NAME.test(name) ? name : null;
};

// The chart's migrate Job, or null when this server migrates as it starts.
export const getMigrateJob: (
  env: Dictionary<string | undefined>,
) => InstallationHealthMigrateJob | null = (
  env: Dictionary<string | undefined>,
): InstallationHealthMigrateJob | null => {
  if (env["RUN_DATABASE_MIGRATIONS_ON_BOOT"] !== "false") {
    return null;
  }

  return {
    release: readKubernetesName(env[HELM_RELEASE_NAME_ENVIRONMENT_KEY]),
    namespace: readKubernetesName(env["POD_NAMESPACE"]),
  };
};
