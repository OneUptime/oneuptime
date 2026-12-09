import { translationKey } from "../Translator";
import { ProbeBehindWork } from "../Probe/ProbeBehind";
import {
  ProbeAutoscaler,
  ProbeHelmDeployment,
  readProbeHelmDeployment,
} from "../Probe/ProbeDeployment";
import { readProbeConfigEnvPrefix } from "../Probe/ProbeReplicaDiagnostics";
import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";

/*
 * A GLOBAL PROBE'S ADVICE, IN THE WORDS OF HOW IT IS RUN (#12962).
 *
 * OneUptime Health's fix for a global probe names the setting that gives
 * it more room. It knew Docker Compose's probes by whose settings in
 * config.env they are set by (configEnvPrefix, #11880) and everything else
 * as "the Helm values": it told a Compose probe that needs more copies to
 * set replicaCount, which Compose cannot run, and a Helm probe that KEDA or
 * the HPA scales to set replicaCount, which the chart then ignores. Now a
 * probe the chart runs says so (ProbeDeployment), and its fixes are:
 *
 *   - the Helm chart's: its own values, probes.<name>. More copies are
 *     replicaCount without an autoscaler; with one, its minReplicas, and its
 *     maxReplicas while that is fewer. Behind on its monitors while its
 *     autoscaler runs as many replicas as it may: raise that maximum.
 *   - Docker Compose's, more than one copy: its own setting in config.env
 *     on its one copy, and more copies on other hosts, as custom probes
 *     with its ID and key (docs/probe/custom-probe). Never a Helm value.
 *   - a probe run by hand, or whose copies say different things: the
 *     PROBE_* variables the probe itself reads.
 *
 * A probe nobody heard from lately is left to the fixes as they were.
 * Inverted batching names the setting the replica that raised it is set
 * by, Compose's or the chart's, and the PROBE_* variables otherwise.
 *
 * The standalone quickstart (compose.quickstart.yml, #13059) runs one
 * global probe, probe-1, set by GLOBAL_PROBE_1_* in the .env beside
 * compose.quickstart.yml, which docker compose -f compose.quickstart.yml
 * up -d applies: its fixes name those, given the install kind. It has no
 * Helm chart and no other probe's settings, so there any other probe reads
 * as one run by hand.
 */

// The global probe the standalone quickstart runs, probe-1: whose settings in its .env set it.
export const QUICKSTART_PROBE_CONFIG_ENV_PREFIX: string = "GLOBAL_PROBE_1";

// Whether a probe's setting is one of the quickstart's probe-1: GLOBAL_PROBE_1_*.
export function isQuickstartProbeSetting(
  setting: string | null | undefined,
): setting is string {
  return (
    typeof setting === "string" &&
    setting.startsWith(`${QUICKSTART_PROBE_CONFIG_ENV_PREFIX}_`)
  );
}

// The Helm chart's probe, as OneUptime Health reads it: and how many copies it heard from lately.
export interface ProbeHelmDeploymentRunning extends ProbeHelmDeployment {
  running: number;
}

// A fix, and the values it is filled with.
export interface ProbeFixWords {
  fix: string;
  values: Record<string, string>;
}

export const INSTALLATION_HEALTH_HELM_PROBE_FIX: Readonly<{
  monitorChecks: string;
  monitorChecksAtMax: string;
  devicePolls: string;
  devicePollsOneCopy: string;
  devicePollsCopies: string;
  devicePollsAutoscaled: string;
  devicePollsAutoscaledRaiseMax: string;
  invertedBatching: string;
}> = {
  monitorChecks: translationKey(
    "Give the probe more CPU and memory, or let it check more monitors at once: raise {{setting}} in the Helm values.",
  ),
  monitorChecksAtMax: translationKey(
    "Its autoscaler already runs as many replicas as it may ({{max}}): raise {{maxSetting}} in the Helm values, or let each check more monitors at once with {{setting}}, and give them the CPU and memory to match.",
  ),
  devicePolls: translationKey(
    "Let the probe poll more devices at once, and give it the CPU to match: raise {{setting}} in the Helm values.",
  ),
  devicePollsOneCopy: translationKey(
    "It polls {{polls}} a minute, and needs to poll {{due}} a minute to poll each as often as set. To keep up, set {{setting}} in the Helm values to {{value}}, and give it the CPU to match.",
  ),
  devicePollsCopies: translationKey(
    "It polls {{polls}} a minute, and needs to poll {{due}} a minute to poll each as often as set. To keep up, set {{copiesSetting}} to {{copies}} and {{setting}} to {{value}} in the Helm values, and give it the CPU to match.",
  ),
  devicePollsAutoscaled: translationKey(
    "It polls {{polls}} a minute, and needs to poll {{due}} a minute to poll each as often as set. To keep up, set {{minSetting}} to {{copies}}, which its autoscaler's maximum of {{max}} allows, and {{setting}} to {{value}} in the Helm values, and give them the CPU to match.",
  ),
  devicePollsAutoscaledRaiseMax: translationKey(
    "It polls {{polls}} a minute, and needs to poll {{due}} a minute to poll each as often as set. To keep up, set {{maxSetting}} and {{minSetting}} to {{copies}} and {{setting}} to {{value}} in the Helm values, and give them the CPU to match.",
  ),
  invertedBatching: translationKey(
    "Raise {{fetchLimitSetting}} (for example 50) and lower {{workersSetting}} in the Helm values to keep throughput with fewer database queries.",
  ),
};

export const INSTALLATION_HEALTH_COMPOSE_PROBE_MORE_FIX: Readonly<{
  devicePollsCopies: string;
  invertedBatching: string;
}> = {
  devicePollsCopies: translationKey(
    "It polls {{polls}} a minute, and needs to poll {{due}} a minute to poll each as often as set, which takes more than one copy of it. To keep up, set {{setting}} in config.env to {{value}} and give it the CPU to match, then run more copies of it on other hosts, {{copies}} in all, as custom probes with its ID and key and PROBE_NETWORK_DEVICE_POLL_CONCURRENCY set to {{value}}.",
  ),
  invertedBatching: translationKey(
    "Raise {{fetchLimitSetting}} (for example 50) and lower {{workersSetting}} in config.env to keep throughput with fewer database queries.",
  ),
};

/*
 * The standalone quickstart's probe-1 (#13059), as Docker Compose's
 * (INSTALLATION_HEALTH_COMPOSE_PROBE_MORE_FIX): its settings in the .env
 * beside compose.quickstart.yml, and more copies as custom probes.
 */
export const INSTALLATION_HEALTH_QUICKSTART_PROBE_MORE_FIX: Readonly<{
  devicePollsCopies: string;
  invertedBatching: string;
}> = {
  devicePollsCopies: translationKey(
    "It polls {{polls}} a minute, and needs to poll {{due}} a minute to poll each as often as set, which takes more than one copy of it. To keep up, set {{setting}} in .env beside compose.quickstart.yml to {{value}}, then run docker compose -f compose.quickstart.yml up -d, and give it the CPU to match. Then run more copies of it on other hosts, {{copies}} in all, as custom probes with its ID and key and PROBE_NETWORK_DEVICE_POLL_CONCURRENCY set to {{value}}.",
  ),
  invertedBatching: translationKey(
    "Raise {{fetchLimitSetting}} (for example 50) and lower {{workersSetting}} in .env beside compose.quickstart.yml to keep throughput with fewer database queries, then run docker compose -f compose.quickstart.yml up -d.",
  ),
};

export const INSTALLATION_HEALTH_CUSTOM_PROBE_FIX: Readonly<{
  monitorChecks: string;
  devicePolls: string;
  devicePollsOneCopy: string;
  devicePollsCopies: string;
}> = {
  monitorChecks: translationKey(
    "Give the probe more CPU and memory, or let it check more monitors at once: raise PROBE_MONITORING_WORKERS where it runs.",
  ),
  devicePolls: translationKey(
    "Let the probe poll more devices at once, and give it the CPU to match: raise PROBE_NETWORK_DEVICE_POLL_CONCURRENCY where it runs.",
  ),
  devicePollsOneCopy: translationKey(
    "It polls {{polls}} a minute, and needs to poll {{due}} a minute to poll each as often as set. To keep up, set PROBE_NETWORK_DEVICE_POLL_CONCURRENCY to {{value}} where it runs, and give it the CPU to match.",
  ),
  devicePollsCopies: translationKey(
    "It polls {{polls}} a minute, and needs to poll {{due}} a minute to poll each as often as set. To keep up, run {{copies}} copies of it, each with PROBE_NETWORK_DEVICE_POLL_CONCURRENCY set to {{value}}, and give them the CPU to match.",
  ),
};

// probes.<name>.keda or probes.<name>.autoscaling: where its autoscaler is set.
function autoscalerPath(helm: ProbeHelmDeployment): string {
  return helm.autoscaler === ProbeAutoscaler.Keda
    ? `${helm.valuesPath}.keda`
    : `${helm.valuesPath}.autoscaling`;
}

/*
 * A behind probe's fix, not sized, when the chart runs it or nobody does
 * (`helm` null: its copies say neither, nor whose config.env it is set by).
 * Null when OneUptime cannot tell (`helm` left out): its fix is the
 * install's. On the standalone quickstart (installKind), which has no Helm
 * chart, a probe the chart says it runs reads as one run by hand.
 */
export function getProbeFixOnDeployment(data: {
  helm: ProbeHelmDeploymentRunning | null | undefined;
  work: ProbeBehindWork;
  installKind?: ServerInstallKind | null | undefined;
}): ProbeFixWords | null {
  const isDevicePolls: boolean = data.work === ProbeBehindWork.DevicePolls;
  const isQuickstart: boolean =
    data.installKind === ServerInstallKind.DockerComposeQuickstart;

  if (data.helm === undefined) {
    return null;
  }

  if (data.helm === null || isQuickstart) {
    return {
      fix: isDevicePolls
        ? INSTALLATION_HEALTH_CUSTOM_PROBE_FIX.devicePolls
        : INSTALLATION_HEALTH_CUSTOM_PROBE_FIX.monitorChecks,
      values: {},
    };
  }

  const helm: ProbeHelmDeploymentRunning = data.helm;

  if (isDevicePolls) {
    return {
      fix: INSTALLATION_HEALTH_HELM_PROBE_FIX.devicePolls,
      values: { setting: `${helm.valuesPath}.networkDevicePollConcurrency` },
    };
  }

  const setting: string = `${helm.valuesPath}.monitoringWorkers`;

  // Its monitors' backlog scales it: at its maximum, only a higher one helps.
  if (
    helm.autoscaler !== ProbeAutoscaler.None &&
    helm.maxReplicas !== null &&
    helm.running >= helm.maxReplicas
  ) {
    return {
      fix: INSTALLATION_HEALTH_HELM_PROBE_FIX.monitorChecksAtMax,
      values: {
        setting: setting,
        max: helm.maxReplicas.toString(),
        maxSetting: `${autoscalerPath(helm)}.maxReplicas`,
      },
    };
  }

  return {
    fix: INSTALLATION_HEALTH_HELM_PROBE_FIX.monitorChecks,
    values: { setting: setting },
  };
}

// A probe run by hand, sized: PROBE_NETWORK_DEVICE_POLL_CONCURRENCY, on each of `copies` copies.
function getCustomDevicePollFix(copies: number, value: string): ProbeFixWords {
  return copies > 1
    ? {
        fix: INSTALLATION_HEALTH_CUSTOM_PROBE_FIX.devicePollsCopies,
        values: { copies: copies.toString(), value: value },
      }
    : {
        fix: INSTALLATION_HEALTH_CUSTOM_PROBE_FIX.devicePollsOneCopy,
        values: { value: value },
      };
}

/*
 * A behind probe's fix sized to what it needs (#11880): `copies` copies,
 * each polling `value` at once, in the words of how it is run. Null for
 * one copy of a Docker Compose probe (`setting`, its own, has its fix) and
 * for a probe OneUptime cannot tell (`helm` left out): their fixes are as
 * they were. On the standalone quickstart (installKind), probe-1's
 * GLOBAL_PROBE_1_* setting names the quickstart's steps; any other probe
 * reads as one run by hand, since the quickstart reads no other probe's
 * settings and has no Helm chart.
 */
export function getDevicePollFixOnDeployment(data: {
  helm: ProbeHelmDeploymentRunning | null | undefined;
  setting: string | null;
  copies: number;
  value: string;
  installKind?: ServerInstallKind | null | undefined;
}): ProbeFixWords | null {
  if (data.installKind === ServerInstallKind.DockerComposeQuickstart) {
    if (isQuickstartProbeSetting(data.setting)) {
      return data.copies > 1
        ? {
            fix: INSTALLATION_HEALTH_QUICKSTART_PROBE_MORE_FIX.devicePollsCopies,
            values: {
              setting: data.setting,
              copies: data.copies.toString(),
              value: data.value,
            },
          }
        : null;
    }

    /*
     * Run by hand, or set by what the quickstart does not read - another
     * probe's settings, the chart's values: the PROBE_* variables. One
     * nobody heard from is left to the fixes as they were.
     */
    const isTold: boolean = Boolean(data.setting) || data.helm !== undefined;

    return isTold ? getCustomDevicePollFix(data.copies, data.value) : null;
  }

  if (data.setting) {
    return data.copies > 1
      ? {
          fix: INSTALLATION_HEALTH_COMPOSE_PROBE_MORE_FIX.devicePollsCopies,
          values: {
            setting: data.setting,
            copies: data.copies.toString(),
            value: data.value,
          },
        }
      : null;
  }

  if (data.helm === undefined) {
    return null;
  }

  if (data.helm === null) {
    return getCustomDevicePollFix(data.copies, data.value);
  }

  const helm: ProbeHelmDeploymentRunning = data.helm;
  const setting: string = `${helm.valuesPath}.networkDevicePollConcurrency`;

  if (data.copies <= 1) {
    return {
      fix: INSTALLATION_HEALTH_HELM_PROBE_FIX.devicePollsOneCopy,
      values: { setting: setting, value: data.value },
    };
  }

  if (helm.autoscaler === ProbeAutoscaler.None) {
    return {
      fix: INSTALLATION_HEALTH_HELM_PROBE_FIX.devicePollsCopies,
      values: {
        setting: setting,
        value: data.value,
        copies: data.copies.toString(),
        copiesSetting: `${helm.valuesPath}.replicaCount`,
      },
    };
  }

  /*
   * The chart sets no replicas while an autoscaler runs them, and their
   * device polls are not what scales them: its minimum keeps the copies
   * running, and its maximum must allow them.
   */
  const values: Record<string, string> = {
    setting: setting,
    value: data.value,
    copies: data.copies.toString(),
    minSetting: `${autoscalerPath(helm)}.minReplicas`,
    maxSetting: `${autoscalerPath(helm)}.maxReplicas`,
  };

  if (helm.maxReplicas !== null && helm.maxReplicas >= data.copies) {
    return {
      fix: INSTALLATION_HEALTH_HELM_PROBE_FIX.devicePollsAutoscaled,
      values: { ...values, max: helm.maxReplicas.toString() },
    };
  }

  return {
    fix: INSTALLATION_HEALTH_HELM_PROBE_FIX.devicePollsAutoscaledRaiseMax,
    values: values,
  };
}

/*
 * Inverted batching's fix, by the replica that raised it: the settings it
 * is set by, in config.env or the Helm values. Null for a replica that
 * says neither: the fix names the PROBE_* variables, as it always did. On
 * the standalone quickstart (installKind), probe-1's GLOBAL_PROBE_1_*
 * settings in its .env, and the PROBE_* variables for any other probe.
 */
export function getInvertedBatchingFixOnDeployment(
  replica:
    | {
        configEnvPrefix?: string | undefined;
        helmDeployment?: ProbeHelmDeployment | undefined;
      }
    | null
    | undefined,
  installKind?: ServerInstallKind | null | undefined,
): ProbeFixWords | null {
  const prefix: string | null = readProbeConfigEnvPrefix(
    replica?.configEnvPrefix,
  );

  if (installKind === ServerInstallKind.DockerComposeQuickstart) {
    return prefix === QUICKSTART_PROBE_CONFIG_ENV_PREFIX
      ? {
          fix: INSTALLATION_HEALTH_QUICKSTART_PROBE_MORE_FIX.invertedBatching,
          values: {
            fetchLimitSetting: `${prefix}_MONITOR_FETCH_LIMIT`,
            workersSetting: `${prefix}_MONITORING_WORKERS`,
          },
        }
      : null;
  }

  if (prefix) {
    return {
      fix: INSTALLATION_HEALTH_COMPOSE_PROBE_MORE_FIX.invertedBatching,
      values: {
        fetchLimitSetting: `${prefix}_MONITOR_FETCH_LIMIT`,
        workersSetting: `${prefix}_MONITORING_WORKERS`,
      },
    };
  }

  const helm: ProbeHelmDeployment | null = readProbeHelmDeployment(
    replica?.helmDeployment,
  );

  if (helm) {
    return {
      fix: INSTALLATION_HEALTH_HELM_PROBE_FIX.invertedBatching,
      values: {
        fetchLimitSetting: `${helm.valuesPath}.monitorFetchLimit`,
        workersSetting: `${helm.valuesPath}.monitoringWorkers`,
      },
    };
  }

  return null;
}
