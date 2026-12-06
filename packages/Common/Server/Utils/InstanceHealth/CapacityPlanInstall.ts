import {
  parseBooleanEnvVar,
  parseEnumEnvVar,
  parseNumberEnvVar,
} from "../EnvParse";
import { HELM_RELEASE_NAME_ENVIRONMENT_KEY } from "../ServerSetup/MigrateJob";
import { getServerInstallKind } from "../ServerSetup/ServerInstallKind";
import WorkerQueues from "../../Infrastructure/WorkerQueues";
import {
  CapacityPlanHelmInstall,
  CapacityPlanInstall,
} from "../../../Types/Capacity/CapacityPlan";
import {
  ALTINITY_CLICKHOUSE_VOLUME_SETTING,
  CLICKHOUSE_VOLUME_SETTING,
  ComposeInstallFacts,
} from "../../../Types/Capacity/CapacityPlanChange";
import {
  SCALE_PROFILE_NAMES,
  readScaleProfileName,
} from "../../../Types/Capacity/ScaleProfiles";
import Dictionary from "../../../Types/Dictionary";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";

/*
 * HOW THIS SERVER RUNS, FOR ONEUPTIME HEALTH > CAPACITY > PLAN (#12915).
 *
 * The plan names the scale profile that fits what the server measured, and
 * prints the change that moves to it, so it reads which profile runs now
 * and what the change has to keep:
 *
 *   - The Helm chart tells its app pods (templates/_capacity-plan.tpl) the
 *     scale it was given and the profile that runs ("none" for the chart's
 *     stock defaults; auto's choice for auto), its own version, and the
 *     value that sizes ClickHouse's volume with its size, and ClickHouse's
 *     shards. HELM_RELEASE_NAME and POD_NAMESPACE name the release. A chart
 *     from before the plan tells none of it: the plan then says it cannot
 *     tell which profile runs.
 *   - Docker Compose tells its app the COMPOSE_FILE, COMPOSE_PROFILES and
 *     COMPOSE_PATH_SEPARATOR npm start handed it (docker-compose.base.yml),
 *     so the lines the plan prints keep the files and profiles config.env
 *     names; and docker-compose.scale.yml marks the app as run with it. The
 *     tiers config.env hands work to are read from the app's own settings,
 *     as the app reads them, and as npm start's check reads them
 *     (Scripts/Install/ScaleTiers.js).
 *
 * The release, the namespace and the chart version go into a command an
 * admin copies, so a value that is not a Kubernetes name or a version is
 * left out, and the command names a placeholder in its place.
 */

// What the chart says of a release with no scale profile: its stock defaults.
export const HELM_NO_SCALE_PROFILE: string = "none";

// A release or namespace name as Kubernetes allows it.
const KUBERNETES_NAME: RegExp = /^[a-z0-9]([-a-z0-9.]{0,251}[a-z0-9])?$/;

// A chart version as Helm writes one (SemVer 2).
const CHART_VERSION: RegExp =
  /^v?[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$/;

const readMatching: (
  value: string | undefined,
  pattern: RegExp,
) => string | null = (
  value: string | undefined,
  pattern: RegExp,
): string | null => {
  const text: string = (value || "").trim();

  return pattern.test(text) ? text : null;
};

// The host name of a URL, in lower case; "" for none.
const hostnameOf: (value: string | undefined) => string = (
  value: string | undefined,
): string => {
  try {
    return new URL((value || "").trim()).hostname.toLowerCase();
  } catch {
    return "";
  }
};

/*
 * What the Helm chart told its app; null when it told nothing (a chart from
 * before the plan, or a Kubernetes install made otherwise).
 */
export const readCapacityPlanHelmInstall: (
  env: Dictionary<string | undefined>,
) => CapacityPlanHelmInstall | null = (
  env: Dictionary<string | undefined>,
): CapacityPlanHelmInstall | null => {
  const profile: string = parseEnumEnvVar<string>(
    "ONEUPTIME_SCALE_PROFILE",
    [HELM_NO_SCALE_PROFILE, ...SCALE_PROFILE_NAMES],
    "",
    { env: env },
  );

  if (!profile) {
    return null;
  }

  const volumeSetting: string = parseEnumEnvVar<string>(
    "ONEUPTIME_CLICKHOUSE_VOLUME_SETTING",
    [CLICKHOUSE_VOLUME_SETTING, ALTINITY_CLICKHOUSE_VOLUME_SETTING],
    "",
    { env: env, isExact: true },
  );
  const volumeSize: string = (
    env["ONEUPTIME_CLICKHOUSE_VOLUME_SIZE"] || ""
  ).trim();

  return {
    scale: parseEnumEnvVar<string>(
      "ONEUPTIME_SCALE",
      ["auto", ...SCALE_PROFILE_NAMES],
      "",
      { env: env },
    ),
    profile: readScaleProfileName(profile),
    release: readMatching(
      env[HELM_RELEASE_NAME_ENVIRONMENT_KEY],
      KUBERNETES_NAME,
    ),
    namespace: readMatching(env["POD_NAMESPACE"], KUBERNETES_NAME),
    chartVersion: readMatching(
      env["ONEUPTIME_HELM_CHART_VERSION"],
      CHART_VERSION,
    ),
    clickhouseVolumeSetting: volumeSetting || null,
    clickhouseVolumeSize: volumeSetting && volumeSize ? volumeSize : null,
    clickhouseShards: parseNumberEnvVar("ONEUPTIME_CLICKHOUSE_SHARDS", 1, {
      env: env,
      min: 1,
      isInteger: true,
    }),
  };
};

/*
 * The scale overlay's tiers this app's settings hand work to, read as the
 * app reads them: DISABLE_QUEUE_WORKERS as EnvironmentConfig does, the
 * critical queues WORKER_QUEUES leaves out as WorkerQueues does.
 */
export const readTiersHandedWork: (
  env: Dictionary<string | undefined>,
) => Array<string> = (env: Dictionary<string | undefined>): Array<string> => {
  const tiers: Array<string> = [];

  if (parseBooleanEnvVar("DISABLE_QUEUE_WORKERS", false, { env: env })) {
    tiers.push("worker");
  }

  if (WorkerQueues.getCriticalWorkerQueues(env).length > 0) {
    tiers.push("critical-worker");
  }

  if (hostnameOf(env["TELEMETRY_WRITER_URL"]) === "telemetry-writer") {
    tiers.push("telemetry-writer");
  }

  if ((env["DATABASE_HOST"] || "").trim().toLowerCase() === "pgbouncer") {
    tiers.push("pgbouncer");
  }

  return tiers;
};

// How npm start ran this Docker Compose server.
export const readCapacityPlanComposeInstall: (
  env: Dictionary<string | undefined>,
) => ComposeInstallFacts = (
  env: Dictionary<string | undefined>,
): ComposeInstallFacts => {
  const textOf: (value: string | undefined) => string | null = (
    value: string | undefined,
  ): string | null => {
    return (value || "").trim() || null;
  };

  return {
    composeFile: textOf(env["ONEUPTIME_COMPOSE_FILE"]),
    composeProfiles: textOf(env["ONEUPTIME_COMPOSE_PROFILES"]),
    pathSeparator: textOf(env["ONEUPTIME_COMPOSE_PATH_SEPARATOR"]),
    hasScaleOverlay: parseBooleanEnvVar(
      "ONEUPTIME_COMPOSE_SCALE_OVERLAY",
      false,
      { env: env },
    ),
    tiersHandedWork: readTiersHandedWork(env),
  };
};

// How this server was installed, and what the plan's change has to keep.
export const readCapacityPlanInstall: (
  env?: Dictionary<string | undefined>,
) => CapacityPlanInstall = (
  env: Dictionary<string | undefined> = process.env,
): CapacityPlanInstall => {
  const kind: ServerInstallKind = getServerInstallKind(env);

  return {
    kind: kind,
    helm:
      kind === ServerInstallKind.Kubernetes
        ? readCapacityPlanHelmInstall(env)
        : null,
    compose:
      kind === ServerInstallKind.DockerCompose
        ? readCapacityPlanComposeInstall(env)
        : null,
  };
};
