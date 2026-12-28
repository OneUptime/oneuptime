import { translationKey } from "../Translator";
import {
  ProbeHelmDeployment,
  readProbeHelmDeployment,
} from "../Probe/ProbeDeployment";
import {
  ProbeFleetProbeDiagnostics,
  ProbeReplicaDiagnostics,
  ProbeReplicaIssue,
  ProbeReplicaIssueKind,
  readProbeConfigEnvPrefix,
} from "../Probe/ProbeReplicaDiagnostics";
import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";
import {
  INSTALLATION_HEALTH_CUSTOM_PROBE_FIX,
  INSTALLATION_HEALTH_HELM_PROBE_FIX,
  QUICKSTART_PROBE_CONFIG_ENV_PREFIX,
} from "./ProbeFixOnDeployment";

/*
 * A PROBE'S COPIES IN TROUBLE, BY WHAT IS WRONG WITH THEM (#12791).
 *
 * Each copy of a probe reports how it runs (ProbeReplicaDiagnostics), and
 * OneUptime Health said "Probe X has degraded replicas experiencing batcher
 * drops, saturated check queues or event-loop stalls", with a fix that
 * sent the admin to settings the Probes page did not show. Now each kind of
 * trouble a probe's copies have is a finding of its own. It names the
 * copies, by the hostnames the Global Probes page's "Probe replicas" card
 * lists them by, says what is wrong, and its fix names the one setting for
 * that kind, as the copy is run: Docker Compose's settings in config.env
 * (configEnvPrefix), the Helm chart's values (helmDeployment), or the
 * PROBE_* variables of a probe run by hand.
 *
 *   - Dropped results: OneUptime did not take them, so no setting of the
 *     probe's gives them back. The fix says where to read why, and that the
 *     count runs from when the copy started.
 *   - Synthetic checks waiting: how many it runs at once. A Helm probe fits
 *     them to its memory limit, up to 4 (Probe's SyntheticMemoryBudget):
 *     below that, its memory is the setting. Docker Compose sets probe-1 no
 *     memory limit once its concurrency is set (config.example.env).
 *   - Network device polls waiting: how many it polls at once.
 *   - Stalls (event-loop drift): CPU. Docker Compose's probes have no CPU
 *     setting, so there it is how many checks it runs at once.
 *
 * The standalone quickstart (compose.quickstart.yml, #13059) runs one
 * probe, probe-1, set by GLOBAL_PROBE_1_* in the .env beside
 * compose.quickstart.yml: its fixes name those and docker compose -f
 * compose.quickstart.yml up -d, given the install kind. Its memory limit,
 * GLOBAL_PROBE_1_MEMORY_LIMIT, is none unless .env sets one. Any other
 * probe reads there as one run by hand: the quickstart reads no other
 * probe's settings and has no Helm chart.
 */

export type ProbeReplicaDegradedKind =
  | ProbeReplicaIssueKind.BatcherDrops
  | ProbeReplicaIssueKind.SyntheticSaturated
  | ProbeReplicaIssueKind.DevicePollSaturated
  | ProbeReplicaIssueKind.HighEventLoopDrift;

// The kinds, in the order their findings are listed: lost results first.
export const PROBE_REPLICA_DEGRADED_KINDS: ReadonlyArray<ProbeReplicaDegradedKind> =
  [
    ProbeReplicaIssueKind.BatcherDrops,
    ProbeReplicaIssueKind.SyntheticSaturated,
    ProbeReplicaIssueKind.DevicePollSaturated,
    ProbeReplicaIssueKind.HighEventLoopDrift,
  ];

// What each finding's id says after "probe-replica-degraded-".
export const PROBE_REPLICA_DEGRADED_ID_PARTS: Readonly<
  Record<ProbeReplicaDegradedKind, string>
> = {
  [ProbeReplicaIssueKind.BatcherDrops]: "dropped-results",
  [ProbeReplicaIssueKind.SyntheticSaturated]: "synthetic-checks",
  [ProbeReplicaIssueKind.DevicePollSaturated]: "device-polls",
  [ProbeReplicaIssueKind.HighEventLoopDrift]: "stalls",
};

/*
 * What is wrong, filled with the probe's name ({{probe}}) and its copies'
 * hostnames ({{replicas}}).
 */
export const PROBE_REPLICA_DEGRADED_WORDS: Readonly<
  Record<ProbeReplicaDegradedKind, string>
> = {
  [ProbeReplicaIssueKind.BatcherDrops]: translationKey(
    "Probe {{probe}} dropped {{results}} it could not hand to OneUptime, on {{replicas}}: their monitors missed those checks.",
  ),
  [ProbeReplicaIssueKind.SyntheticSaturated]: translationKey(
    "Probe {{probe}} has more synthetic checks than it runs at once, on {{replicas}}: they wait for a browser, or are refused once its queue is full, so their monitors are checked late or not at all.",
  ),
  [ProbeReplicaIssueKind.DevicePollSaturated]: translationKey(
    "Probe {{probe}} polls as many network devices at once as it may, on {{replicas}}: the other polls wait, so devices are polled late.",
  ),
  [ProbeReplicaIssueKind.HighEventLoopDrift]: translationKey(
    "Probe {{probe}} stalled for up to {{stall}} at a time, on {{replicas}}: it is short of CPU, so its checks can time out and their monitors seem down.",
  ),
};

// How many results the copies dropped ({{results}}).
export const PROBE_REPLICA_DROPPED_RESULTS: Readonly<{
  one: string;
  other: string;
}> = {
  one: translationKey("{{count}} check result"),
  other: translationKey("{{count}} check results"),
};

export const PROBE_REPLICA_DEGRADED_FIX: Readonly<{
  droppedResults: string;
  composeSyntheticChecks: string;
  helmSyntheticChecksMemory: string;
  helmSyntheticChecks: string;
  customSyntheticChecks: string;
  composeDevicePolls: string;
  composeStalls: string;
  helmStalls: string;
  customStalls: string;
  quickstartSyntheticChecks: string;
  quickstartDevicePolls: string;
  quickstartStalls: string;
}> = {
  droppedResults: translationKey(
    "OneUptime did not take them in time: it was restarting or out of reach, or answered busy while its queue was full, and the probe's log says which. Fix that, then restart the probe: the count runs from when it started.",
  ),
  composeSyntheticChecks: translationKey(
    "Let it run more synthetic checks at once: raise {{setting}} in config.env, then run npm start. Each check takes up to 1.5 GiB of memory, so give the server the memory for them.",
  ),
  helmSyntheticChecksMemory: translationKey(
    "It runs as many synthetic checks at once as fit its memory limit: raise {{setting}} in the Helm values, about 1.5 GiB for each more, then run helm upgrade.",
  ),
  helmSyntheticChecks: translationKey(
    "Let it run more synthetic checks at once: raise {{setting}} in the Helm values, and its memory limit to match, about 1.5 GiB for each, then run helm upgrade.",
  ),
  customSyntheticChecks: translationKey(
    "Let it run more synthetic checks at once: raise PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY where it runs, and give it the memory for them, up to 1.5 GiB each.",
  ),
  composeDevicePolls: translationKey(
    "Let the probe poll more devices at once, and give it the CPU to match: raise {{setting}} in config.env, then run npm start.",
  ),
  composeStalls: translationKey(
    "Give the server more CPU, or have the probe run fewer checks at once: lower {{setting}} in config.env, then run npm start.",
  ),
  helmStalls: translationKey(
    "Give the probe more CPU: raise {{setting}} in the Helm values, and its CPU limit with it if it has one, then run helm upgrade.",
  ),
  customStalls: translationKey(
    "Give the probe more CPU where it runs, or have it run fewer checks at once: lower PROBE_MONITORING_WORKERS.",
  ),
  // The standalone quickstart's probe-1 (#13059), beside Docker Compose's.
  quickstartSyntheticChecks: translationKey(
    "Let it run more synthetic checks at once: raise {{setting}} in .env beside compose.quickstart.yml, and GLOBAL_PROBE_1_MEMORY_LIMIT with it if .env sets one, then run docker compose -f compose.quickstart.yml up -d. Each check takes up to 1.5 GiB of memory, so give the server the memory for them.",
  ),
  quickstartDevicePolls: translationKey(
    "Let the probe poll more devices at once, and give it the CPU to match: raise {{setting}} in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d.",
  ),
  quickstartStalls: translationKey(
    "Give the server more CPU, or have the probe run fewer checks at once: lower {{setting}} in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d.",
  ),
};

/*
 * How many synthetic checks a probe runs at once while nothing sets it and
 * no memory limit holds it to fewer (Probe's SyntheticMemoryBudget).
 */
export const PROBE_SYNTHETIC_CHECKS_AT_ONCE_UNSET: number = 4;

// The most copies a finding names: the card lists them all.
export const PROBE_REPLICA_DEGRADED_NAMED_REPLICAS: number = 5;

export interface ProbeReplicaDegradedPlural {
  count: number;
  one: string;
  other: string;
}

// One finding's words, fix and values: its id, title and page are the builder's.
export interface ProbeReplicaDegradedFinding {
  kind: ProbeReplicaDegradedKind;
  idPart: string;
  words: string;
  fix: string;
  values: Record<string, string>;
  plurals: Record<string, ProbeReplicaDegradedPlural>;
}

interface ProbeFix {
  fix: string;
  values: Record<string, string>;
}

// The copies a kind of trouble was found on, in the order they were.
function getAffected(
  probe: ProbeFleetProbeDiagnostics,
  kind: ProbeReplicaDegradedKind,
): {
  issues: Array<ProbeReplicaIssue>;
  replicas: Array<ProbeReplicaDiagnostics>;
} {
  const issues: Array<ProbeReplicaIssue> = (
    probe.evaluation?.issues || []
  ).filter((issue: ProbeReplicaIssue): boolean => {
    return issue.kind === kind;
  });
  const instanceIds: Set<string> = new Set<string>(
    issues.map((issue: ProbeReplicaIssue): string => {
      return issue.instanceId;
    }),
  );

  return {
    issues: issues,
    replicas: (probe.replicas || []).filter(
      (replica: ProbeReplicaDiagnostics): boolean => {
        return instanceIds.has(replica.instanceId);
      },
    ),
  };
}

// "a, b, c", at most PROBE_REPLICA_DEGRADED_NAMED_REPLICAS, then "…".
function nameReplicas(hostnames: Array<string>): string {
  const unique: Array<string> = Array.from(new Set(hostnames));
  const named: string = unique
    .slice(0, PROBE_REPLICA_DEGRADED_NAMED_REPLICAS)
    .join(", ");

  return unique.length > PROBE_REPLICA_DEGRADED_NAMED_REPLICAS
    ? `${named}, …`
    : named;
}

/*
 * How the first of a kind's copies is run, which names its fix: the
 * standalone quickstart's probe-1 (quickstartPrefix, GLOBAL_PROBE_1),
 * Docker Compose's (prefix), the chart's (helm), or by hand (none).
 */
interface ProbeRunBy {
  quickstartPrefix: string | null;
  prefix: string | null;
  helm: ProbeHelmDeployment | null;
}

function getSyntheticChecksFix(
  replica: ProbeReplicaDiagnostics | undefined,
  runBy: ProbeRunBy,
): ProbeFix {
  const prefix: string | null = runBy.prefix;
  const helm: ProbeHelmDeployment | null = runBy.helm;

  if (runBy.quickstartPrefix) {
    return {
      fix: PROBE_REPLICA_DEGRADED_FIX.quickstartSyntheticChecks,
      values: {
        setting: `${runBy.quickstartPrefix}_SYNTHETIC_MONITOR_MAX_CONCURRENCY`,
      },
    };
  }

  if (prefix) {
    return {
      fix: PROBE_REPLICA_DEGRADED_FIX.composeSyntheticChecks,
      values: { setting: `${prefix}_SYNTHETIC_MONITOR_MAX_CONCURRENCY` },
    };
  }

  if (helm) {
    /*
     * Fitted to the memory limit of the browser runner in its pod, below
     * what it runs while nothing holds it.
     */
    const isHeldByMemory: boolean =
      replica !== undefined &&
      replica.syntheticSlotsTotal > 0 &&
      replica.syntheticSlotsTotal < PROBE_SYNTHETIC_CHECKS_AT_ONCE_UNSET;

    return isHeldByMemory
      ? {
          fix: PROBE_REPLICA_DEGRADED_FIX.helmSyntheticChecksMemory,
          values: {
            setting: `${helm.valuesPath}.browserRunner.resources.limits.memory`,
          },
        }
      : {
          fix: PROBE_REPLICA_DEGRADED_FIX.helmSyntheticChecks,
          values: {
            setting: `${helm.valuesPath}.syntheticMonitorMaxConcurrency`,
          },
        };
  }

  return { fix: PROBE_REPLICA_DEGRADED_FIX.customSyntheticChecks, values: {} };
}

function getDevicePollsFix(runBy: ProbeRunBy): ProbeFix {
  const prefix: string | null = runBy.prefix;
  const helm: ProbeHelmDeployment | null = runBy.helm;

  if (runBy.quickstartPrefix) {
    return {
      fix: PROBE_REPLICA_DEGRADED_FIX.quickstartDevicePolls,
      values: {
        setting: `${runBy.quickstartPrefix}_NETWORK_DEVICE_POLL_CONCURRENCY`,
      },
    };
  }

  if (prefix) {
    return {
      fix: PROBE_REPLICA_DEGRADED_FIX.composeDevicePolls,
      values: { setting: `${prefix}_NETWORK_DEVICE_POLL_CONCURRENCY` },
    };
  }

  if (helm) {
    return {
      fix: INSTALLATION_HEALTH_HELM_PROBE_FIX.devicePolls,
      values: { setting: `${helm.valuesPath}.networkDevicePollConcurrency` },
    };
  }

  return { fix: INSTALLATION_HEALTH_CUSTOM_PROBE_FIX.devicePolls, values: {} };
}

function getStallsFix(runBy: ProbeRunBy): ProbeFix {
  const prefix: string | null = runBy.prefix;
  const helm: ProbeHelmDeployment | null = runBy.helm;

  if (runBy.quickstartPrefix) {
    return {
      fix: PROBE_REPLICA_DEGRADED_FIX.quickstartStalls,
      values: { setting: `${runBy.quickstartPrefix}_MONITORING_WORKERS` },
    };
  }

  if (prefix) {
    return {
      fix: PROBE_REPLICA_DEGRADED_FIX.composeStalls,
      values: { setting: `${prefix}_MONITORING_WORKERS` },
    };
  }

  if (helm) {
    return {
      fix: PROBE_REPLICA_DEGRADED_FIX.helmStalls,
      values: { setting: `${helm.valuesPath}.resources.requests.cpu` },
    };
  }

  return { fix: PROBE_REPLICA_DEGRADED_FIX.customStalls, values: {} };
}

/*
 * The findings of one probe's copies: one for each kind of trouble any of
 * them has, in PROBE_REPLICA_DEGRADED_KINDS' order. `secondsWords` says a
 * number of seconds ("{{count}} seconds"), the catalogue's. `installKind`
 * says the standalone quickstart's (#13059); left out, the fixes read as
 * they always did.
 */
export function getProbeReplicaDegradedFindings(data: {
  probe: ProbeFleetProbeDiagnostics;
  secondsWords: Readonly<{ one: string; other: string }>;
  installKind?: ServerInstallKind | null | undefined;
}): Array<ProbeReplicaDegradedFinding> {
  const findings: Array<ProbeReplicaDegradedFinding> = [];
  const counts: Partial<Record<ProbeReplicaIssueKind, number>> =
    data.probe.evaluation?.issueCountsByKind || {};
  const isQuickstart: boolean =
    data.installKind === ServerInstallKind.DockerComposeQuickstart;

  for (const kind of PROBE_REPLICA_DEGRADED_KINDS) {
    const affected: {
      issues: Array<ProbeReplicaIssue>;
      replicas: Array<ProbeReplicaDiagnostics>;
    } = getAffected(data.probe, kind);

    if ((counts[kind] || 0) <= 0 && affected.issues.length === 0) {
      continue;
    }

    // The copies it was found on; every copy when the evaluation names none.
    const named: Array<ProbeReplicaDiagnostics> =
      affected.replicas.length > 0
        ? affected.replicas
        : data.probe.replicas || [];
    const hostnames: Array<string> =
      affected.issues.length > 0
        ? affected.issues.map((issue: ProbeReplicaIssue): string => {
            return issue.hostname;
          })
        : named.map((replica: ProbeReplicaDiagnostics): string => {
            return replica.hostname;
          });
    const first: ProbeReplicaDiagnostics | undefined = named[0];
    // How the first of them is run: its own settings name the fix.
    const prefix: string | null = readProbeConfigEnvPrefix(
      first?.configEnvPrefix,
    );
    /*
     * On the standalone quickstart, its probe-1 names the quickstart's own
     * steps, and any other probe the PROBE_* variables of one run by hand.
     */
    const runBy: ProbeRunBy = isQuickstart
      ? {
          quickstartPrefix:
            prefix === QUICKSTART_PROBE_CONFIG_ENV_PREFIX ? prefix : null,
          prefix: null,
          helm: null,
        }
      : {
          quickstartPrefix: null,
          prefix: prefix,
          helm: prefix ? null : readProbeHelmDeployment(first?.helmDeployment),
        };
    const values: Record<string, string> = {
      replicas: nameReplicas(hostnames) || data.probe.probeName,
    };
    const plurals: Record<string, ProbeReplicaDegradedPlural> = {};
    let fix: ProbeFix;

    switch (kind) {
      case ProbeReplicaIssueKind.BatcherDrops: {
        plurals["results"] = {
          count: named.reduce(
            (total: number, replica: ProbeReplicaDiagnostics): number => {
              return (
                total +
                replica.monitorBatcherDroppedCount +
                replica.deviceBatcherDroppedCount
              );
            },
            0,
          ),
          ...PROBE_REPLICA_DROPPED_RESULTS,
        };
        fix = { fix: PROBE_REPLICA_DEGRADED_FIX.droppedResults, values: {} };
        break;
      }
      case ProbeReplicaIssueKind.SyntheticSaturated: {
        fix = getSyntheticChecksFix(first, runBy);
        break;
      }
      case ProbeReplicaIssueKind.DevicePollSaturated: {
        fix = getDevicePollsFix(runBy);
        break;
      }
      case ProbeReplicaIssueKind.HighEventLoopDrift: {
        const driftMs: number = Math.max(
          0,
          ...named.map((replica: ProbeReplicaDiagnostics): number => {
            return replica.eventLoopMaxDriftMs;
          }),
        );

        plurals["stall"] = {
          count: Math.max(1, Math.round(driftMs / 1000)),
          ...data.secondsWords,
        };
        fix = getStallsFix(runBy);
        break;
      }
    }

    findings.push({
      kind: kind,
      idPart: PROBE_REPLICA_DEGRADED_ID_PARTS[kind],
      words: PROBE_REPLICA_DEGRADED_WORDS[kind],
      fix: fix.fix,
      values: { ...values, ...fix.values },
      plurals: plurals,
    });
  }

  return findings;
}
