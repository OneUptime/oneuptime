import { translationKey } from "../Translator";
import { ProbeBehindWork } from "../Probe/ProbeBehind";
import {
  ProbeAutoscaler,
  ProbeHelmDeployment,
  readProbeHelmDeployment,
} from "../Probe/ProbeDeployment";
import { readProbeConfigEnvPrefix } from "../Probe/ProbeReplicaDiagnostics";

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
 */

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
 * install's.
 */
export function getProbeFixOnDeployment(data: {
  helm: ProbeHelmDeploymentRunning | null | undefined;
  work: ProbeBehindWork;
}): ProbeFixWords | null {
  const isDevicePolls: boolean = data.work === ProbeBehindWork.DevicePolls;

  if (data.helm === undefined) {
    return null;
  }

  if (data.helm === null) {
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

/*
 * A behind probe's fix sized to what it needs (#11880): `copies` copies,
 * each polling `value` at once, in the words of how it is run. Null for
 * one copy of a Docker Compose probe (`setting`, its own, has its fix) and
 * for a probe OneUptime cannot tell (`helm` left out): their fixes are as
 * they were.
 */
export function getDevicePollFixOnDeployment(data: {
  helm: ProbeHelmDeploymentRunning | null | undefined;
  setting: string | null;
  copies: number;
  value: string;
}): ProbeFixWords | null {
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
    return data.copies > 1
      ? {
          fix: INSTALLATION_HEALTH_CUSTOM_PROBE_FIX.devicePollsCopies,
          values: { copies: data.copies.toString(), value: data.value },
        }
      : {
          fix: INSTALLATION_HEALTH_CUSTOM_PROBE_FIX.devicePollsOneCopy,
          values: { value: data.value },
        };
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
 * says neither: the fix names the PROBE_* variables, as it always did.
 */
export function getInvertedBatchingFixOnDeployment(
  replica:
    | {
        configEnvPrefix?: string | undefined;
        helmDeployment?: ProbeHelmDeployment | undefined;
      }
    | null
    | undefined,
): ProbeFixWords | null {
  const prefix: string | null = readProbeConfigEnvPrefix(
    replica?.configEnvPrefix,
  );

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
