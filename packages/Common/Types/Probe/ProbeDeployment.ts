import Dictionary from "../Dictionary";

/*
 * HOW THE HELM CHART RUNS A PROBE, AS THE PROBE SAYS ITSELF (#12962).
 *
 * OneUptime Health's advice for a probe that is behind names the setting
 * that gives it more room. Docker Compose's probes say whose settings in
 * config.env they are set by (PROBE_CONFIG_ENV_PREFIX, #11880). The Helm
 * chart's probes say where their values are - probes.<name> - and which
 * autoscaler runs their replicas, with its maximum: with KEDA or the
 * HorizontalPodAutoscaler on, the chart sets no replicas on the
 * Deployment, so replicaCount does nothing, and keda.maxReplicas (or
 * autoscaling.maxReplicas) is what lets it run more. templates/probe.yaml
 * hands each probe these as PROBE_DEPLOYED_BY=helm, PROBE_HELM_VALUES_PATH,
 * PROBE_AUTOSCALER and PROBE_AUTOSCALER_MAX_REPLICAS; the probe reports them
 * on /alive (ProbeReplicaDiagnostics.helmDeployment). A probe run by hand
 * says neither, and is told the PROBE_* variables.
 *
 * Nothing but these shapes is read, so what a probe reports can never make
 * the advice say anything else.
 */

export enum ProbeAutoscaler {
  None = "none",
  Keda = "keda",
  Hpa = "hpa",
}

export interface ProbeHelmDeployment {
  // Where the probe's values are: probes.<name>.
  valuesPath: string;
  autoscaler: ProbeAutoscaler;
  // The most replicas its autoscaler may run; null without one, or unset.
  maxReplicas: number | null;
}

export const PROBE_HELM_DEPLOYMENT_ENVIRONMENT: {
  deployedBy: string;
  valuesPath: string;
  autoscaler: string;
  maxReplicas: string;
} = {
  deployedBy: "PROBE_DEPLOYED_BY",
  valuesPath: "PROBE_HELM_VALUES_PATH",
  autoscaler: "PROBE_AUTOSCALER",
  maxReplicas: "PROBE_AUTOSCALER_MAX_REPLICAS",
};

// What PROBE_DEPLOYED_BY says of the chart's probes.
export const PROBE_DEPLOYED_BY_HELM: string = "helm";

// probes.<name>, a name as a values key the chart's probes are written with.
export const PROBE_HELM_VALUES_PATH_PATTERN: RegExp =
  /^probes\.[A-Za-z0-9][A-Za-z0-9_-]{0,62}$/;

// More than any autoscaler of a probe would run.
const MAX_AUTOSCALER_REPLICAS: number = 10000;

function readMaxReplicas(value: unknown): number | null {
  const count: number =
    typeof value === "string" && value.trim() !== ""
      ? Number(value.trim())
      : typeof value === "number"
        ? value
        : NaN;

  return Number.isInteger(count) &&
    count >= 1 &&
    count <= MAX_AUTOSCALER_REPLICAS
    ? count
    : null;
}

function readAutoscaler(value: unknown): ProbeAutoscaler | null {
  const autoscaler: string = typeof value === "string" ? value.trim() : "";

  return Object.values(ProbeAutoscaler).includes(autoscaler as ProbeAutoscaler)
    ? (autoscaler as ProbeAutoscaler)
    : null;
}

function readDeployment(data: {
  valuesPath: unknown;
  autoscaler: unknown;
  maxReplicas: unknown;
}): ProbeHelmDeployment | null {
  const valuesPath: string =
    typeof data.valuesPath === "string" ? data.valuesPath.trim() : "";
  const autoscaler: ProbeAutoscaler | null = readAutoscaler(data.autoscaler);

  if (!PROBE_HELM_VALUES_PATH_PATTERN.test(valuesPath) || !autoscaler) {
    return null;
  }

  return {
    valuesPath: valuesPath,
    autoscaler: autoscaler,
    maxReplicas:
      autoscaler === ProbeAutoscaler.None
        ? null
        : readMaxReplicas(data.maxReplicas),
  };
}

// What a probe reported on /alive, or null for anything the chart would not have.
export function readProbeHelmDeployment(
  value: unknown,
): ProbeHelmDeployment | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const record: Record<string, unknown> = value as Record<string, unknown>;

  return readDeployment({
    valuesPath: record["valuesPath"],
    autoscaler: record["autoscaler"],
    maxReplicas: record["maxReplicas"],
  });
}

// What the chart told this probe, or null on a probe it does not run.
export function readProbeHelmDeploymentFromEnvironment(
  env: Dictionary<string | undefined>,
): ProbeHelmDeployment | null {
  if (
    (env[PROBE_HELM_DEPLOYMENT_ENVIRONMENT.deployedBy] || "").trim() !==
    PROBE_DEPLOYED_BY_HELM
  ) {
    return null;
  }

  return readDeployment({
    valuesPath: env[PROBE_HELM_DEPLOYMENT_ENVIRONMENT.valuesPath],
    autoscaler: env[PROBE_HELM_DEPLOYMENT_ENVIRONMENT.autoscaler],
    maxReplicas: env[PROBE_HELM_DEPLOYMENT_ENVIRONMENT.maxReplicas],
  });
}

// Whether two copies say they are deployed alike.
export function isSameProbeHelmDeployment(
  a: ProbeHelmDeployment,
  b: ProbeHelmDeployment,
): boolean {
  return (
    a.valuesPath === b.valuesPath &&
    a.autoscaler === b.autoscaler &&
    a.maxReplicas === b.maxReplicas
  );
}
