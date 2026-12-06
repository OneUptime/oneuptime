import { ProbeAutoscaler, ProbeHelmDeployment } from "../Probe/ProbeDeployment";
import {
  ProbeReplicaDiagnostics,
  ProbeReplicaIssue,
  evaluateProbeReplicaDiagnostics,
  getProbeHelmDeployment,
} from "../Probe/ProbeReplicaDiagnostics";
import ProbeReplicaFactsUtil, {
  ProbeReplicaFacts,
} from "../Probe/ProbeReplicaFacts";
import {
  GlobalRunnerHeartbeat,
  GlobalRunnerHeartbeats,
} from "../Runner/GlobalRunnerHeartbeats";
import {
  ComponentRunnerVersion,
  GLOBAL_PROBE_REPLICA_FRESH_FOR_MS,
} from "./ComponentVersions";

/*
 * EVERY GLOBAL PROBE AND GLOBAL RUNNER, ON ONE PAGE (#12966).
 *
 * A project has its Fleet console (#11670): every agent, collector, custom
 * probe and Runner, with its status, release and last heartbeat. What a
 * master admin runs for every project was on three pages: the global
 * probes' status on Health > Global Probes, their releases on Health >
 * Versions, the global Runners' status on Settings > Global Runners - and
 * how busy a probe's replicas are on none.
 *
 * OneUptime Health > Fleet lists them together, on every edition
 * (InstallationFleet, from GET /api/admin/health/fleet):
 *
 *   - each global probe, with its status as Health > Global Probes shows it
 *     (Connected, Behind by how far, Disconnected), its release against the
 *     server's, when it last reported, how many replicas report, how busy
 *     they are (getProbeLoad) and the autoscaler the Helm chart runs them
 *     with;
 *   - each global Runner, with its status as Settings > Global Runners shows
 *     it, its release against the server's, and its last heartbeat;
 *   - on each row, the findings of OneUptime Health that name it
 *     (getFindingsOf).
 *
 * Health > Global Probes reads it too, for each replica of each global
 * probe and what it reported (#12956).
 *
 * Pure, with no Node or browser APIs.
 */

// What a global probe's replicas that report are doing, added up.
export interface FleetProbeLoad {
  monitorSlotsUsed: number;
  monitorSlotsTotal: number;
  syntheticSlotsUsed: number;
  syntheticSlotsTotal: number;
  devicePollSlotsUsed: number;
  devicePollSlotsTotal: number;
  // Results waiting to be sent to OneUptime.
  resultsQueued: number;
  // Results dropped since each replica started (its batchers were full).
  resultsDropped: number;
}

// A global probe's replicas that report, as the Fleet page counts them (getProbeReplicas).
export interface FleetProbeReplicas {
  // Its replicas that reported in the last 3 minutes, and the ones of them in trouble.
  replicaCount: number;
  unhealthyReplicaCount: number;
  // Null while none of its replicas reports.
  load: FleetProbeLoad | null;
  /*
   * The autoscaler the Helm chart runs its replicas with, and the most it
   * may run; null when the chart runs it with none, does not run it, or
   * its replicas say different things.
   */
  autoscaler: ProbeAutoscaler | null;
  maxReplicas: number | null;
  /*
   * Every replica the server keeps a report of, for 5 minutes
   * (ProbeReplicaDiagnosticsStore) - the ones OneUptime Health's findings
   * judge - with what each reported and the trouble found in it, as
   * Health > Global Probes lists them (#12956).
   */
  replicas: Array<ProbeReplicaFacts>;
}

// A global probe, as the Fleet page lists it.
export interface FleetGlobalProbe extends FleetProbeReplicas {
  id: string;
  name: string;
  /*
   * As its Probe row has them, for its status (the Admin Dashboard's
   * GlobalProbeStatus): ISO times, null when there is none.
   */
  lastAlive: string | null;
  checksLateSince: string | null;
  checksLastLateAt: string | null;
  checksLastLateDueAt: string | null;
  devicePollsLateSince: string | null;
  devicePollsLastLateAt: string | null;
  devicePollsLastLateDueAt: string | null;
  // The release it last reported; null when it never did.
  version: string | null;
}

// A global Runner, as the Fleet page lists it.
export interface FleetGlobalRunner {
  id: string;
  name: string;
  // Its last heartbeat (ISO); null when it never heartbeated.
  lastAlive: string | null;
  version: string | null;
}

// What OneUptime Health > Fleet shows.
export interface InstallationFleet {
  checkedAt: string;
  // How the server was installed (ServerInstallKind), for how to update a part.
  installKind: string;
  serverVersion: string;
  // Null when they could not be read (PostgreSQL down, or the read failed): never empty then.
  globalProbes: Array<FleetGlobalProbe> | null;
  globalRunners: Array<FleetGlobalRunner> | null;
}

type JSONRecord = Record<string, unknown>;

const isRecord: (value: unknown) => value is JSONRecord = (
  value: unknown,
): value is JSONRecord => {
  return typeof value === "object" && value !== null && !Array.isArray(value);
};

const readText: (value: unknown, max?: number) => string | null = (
  value: unknown,
  max: number = 255,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const text: string = value.trim();

  return text ? text.slice(0, max) : null;
};

// A count, never below 0; 0 for what is not one.
const readCount: (value: unknown) => number = (value: unknown): number => {
  return typeof value === "number" && Number.isFinite(value) && value > 0
    ? Math.floor(value)
    : 0;
};

const readList: <T>(
  value: unknown,
  read: (item: JSONRecord) => T | null,
) => Array<T> | null = <T>(
  value: unknown,
  read: (item: JSONRecord) => T | null,
): Array<T> | null => {
  if (!Array.isArray(value)) {
    return null;
  }

  const items: Array<T> = [];

  for (const item of value) {
    const read_: T | null = isRecord(item) ? read(item) : null;

    if (read_) {
      items.push(read_);
    }
  }

  return items;
};

const AUTOSCALERS: ReadonlyArray<string> = Object.values(ProbeAutoscaler);

const readLoad: (value: unknown) => FleetProbeLoad | null = (
  value: unknown,
): FleetProbeLoad | null => {
  if (!isRecord(value)) {
    return null;
  }

  return {
    monitorSlotsUsed: readCount(value["monitorSlotsUsed"]),
    monitorSlotsTotal: readCount(value["monitorSlotsTotal"]),
    syntheticSlotsUsed: readCount(value["syntheticSlotsUsed"]),
    syntheticSlotsTotal: readCount(value["syntheticSlotsTotal"]),
    devicePollSlotsUsed: readCount(value["devicePollSlotsUsed"]),
    devicePollSlotsTotal: readCount(value["devicePollSlotsTotal"]),
    resultsQueued: readCount(value["resultsQueued"]),
    resultsDropped: readCount(value["resultsDropped"]),
  };
};

export default class InstallationFleetUtil {
  /*
   * The replicas that reported in the last GLOBAL_PROBE_REPLICA_FRESH_FOR_MS,
   * as Health > Versions counts them: the ones running now.
   */
  public static getReportingReplicas(
    replicas: ReadonlyArray<ProbeReplicaDiagnostics>,
    now: Date,
  ): Array<ProbeReplicaDiagnostics> {
    return replicas.filter((replica: ProbeReplicaDiagnostics): boolean => {
      const reportedAt: number = Date.parse(replica.reportedAt);

      return (
        Number.isFinite(reportedAt) &&
        now.getTime() - reportedAt <= GLOBAL_PROBE_REPLICA_FRESH_FOR_MS
      );
    });
  }

  /*
   * What a global probe's replicas are doing, added up: the slots each
   * holds, and the results each has queued and dropped. Null without a
   * replica.
   */
  public static getProbeLoad(
    replicas: ReadonlyArray<ProbeReplicaDiagnostics>,
  ): FleetProbeLoad | null {
    if (replicas.length === 0) {
      return null;
    }

    const load: FleetProbeLoad = {
      monitorSlotsUsed: 0,
      monitorSlotsTotal: 0,
      syntheticSlotsUsed: 0,
      syntheticSlotsTotal: 0,
      devicePollSlotsUsed: 0,
      devicePollSlotsTotal: 0,
      resultsQueued: 0,
      resultsDropped: 0,
    };

    for (const replica of replicas) {
      load.monitorSlotsUsed += readCount(replica.monitorSlotsUsed);
      load.monitorSlotsTotal += readCount(replica.monitorSlotsTotal);
      load.syntheticSlotsUsed += readCount(replica.syntheticSlotsUsed);
      load.syntheticSlotsTotal += readCount(replica.syntheticSlotsTotal);
      load.devicePollSlotsUsed += readCount(replica.devicePollSlotsUsed);
      load.devicePollSlotsTotal += readCount(replica.devicePollSlotsTotal);
      load.resultsQueued +=
        readCount(replica.monitorBatcherQueueSize) +
        readCount(replica.deviceBatcherQueueSize);
      load.resultsDropped +=
        readCount(replica.monitorBatcherDroppedCount) +
        readCount(replica.deviceBatcherDroppedCount);
    }

    return load;
  }

  /*
   * A global probe's replicas as the Fleet page counts them: the ones that
   * report now, how many of them are in trouble (as OneUptime Health's
   * findings judge them, evaluateProbeReplicaDiagnostics), what they do,
   * added up, and the autoscaler the Helm chart runs them with - then
   * every replica the server keeps, with what it reported (#12956).
   */
  public static getProbeReplicas(
    replicas: ReadonlyArray<ProbeReplicaDiagnostics>,
    now: Date,
  ): FleetProbeReplicas {
    const reporting: Array<ProbeReplicaDiagnostics> =
      InstallationFleetUtil.getReportingReplicas(replicas, now);
    // What OneUptime Health's findings find in them, all of them as they judge them.
    const issues: Array<ProbeReplicaIssue> =
      replicas.length > 0
        ? evaluateProbeReplicaDiagnostics(replicas).issues
        : [];
    const deployment: {
      helm: ProbeHelmDeployment | null;
      running: number;
    } | null = getProbeHelmDeployment({
      replicas: reporting,
      now: now,
      withinMs: GLOBAL_PROBE_REPLICA_FRESH_FOR_MS,
    });
    const helm: ProbeHelmDeployment | null = deployment?.helm || null;

    return {
      replicaCount: reporting.length,
      unhealthyReplicaCount:
        reporting.length > 0
          ? evaluateProbeReplicaDiagnostics(reporting).unhealthyReplicaCount
          : 0,
      load: InstallationFleetUtil.getProbeLoad(reporting),
      autoscaler:
        helm && helm.autoscaler !== ProbeAutoscaler.None
          ? helm.autoscaler
          : null,
      maxReplicas:
        helm && helm.autoscaler !== ProbeAutoscaler.None
          ? helm.maxReplicas
          : null,
      replicas: replicas.map(
        (replica: ProbeReplicaDiagnostics): ProbeReplicaFacts => {
          return ProbeReplicaFactsUtil.getFacts(replica, issues);
        },
      ),
    };
  }

  /*
   * The global Runners as the Fleet page lists them: the ones OneUptime
   * Health hears from (GlobalRunnerHeartbeatsReader, which lists none while
   * Runbooks and Code are both switched off, as no work runs on one), each
   * with the release Health > Versions reads for it, by id; none when that
   * could not be read.
   */
  public static getGlobalRunners(data: {
    heartbeats: GlobalRunnerHeartbeats;
    versions: ReadonlyArray<ComponentRunnerVersion> | null;
  }): Array<FleetGlobalRunner> {
    const versionOf: Map<string, string | null> = new Map<
      string,
      string | null
    >();

    for (const runner of data.versions || []) {
      versionOf.set(runner.id, runner.version);
    }

    return data.heartbeats.runners
      .filter((runner: GlobalRunnerHeartbeat): boolean => {
        return Boolean(runner.id);
      })
      .map((runner: GlobalRunnerHeartbeat): FleetGlobalRunner => {
        return {
          id: runner.id,
          name: runner.name.trim() || runner.id,
          lastAlive: runner.lastAlive,
          version: versionOf.get(runner.id) || null,
        };
      });
  }

  // What GET /admin/health/fleet answered, as the page reads it back; null when it is not that.
  public static readFleet(value: unknown): InstallationFleet | null {
    if (!isRecord(value)) {
      return null;
    }

    const checkedAt: string | null = readText(value["checkedAt"], 64);

    if (!checkedAt) {
      return null;
    }

    return {
      checkedAt: checkedAt,
      installKind: readText(value["installKind"], 64) || "unknown",
      serverVersion: readText(value["serverVersion"], 100) || "unknown",
      globalProbes: readList<FleetGlobalProbe>(
        value["globalProbes"],
        (item: JSONRecord): FleetGlobalProbe | null => {
          const id: string | null = readText(item["id"], 100);

          if (!id) {
            return null;
          }

          const autoscaler: string | null = readText(item["autoscaler"], 64);
          const maxReplicas: number = readCount(item["maxReplicas"]);

          return {
            id: id,
            name: readText(item["name"]) || id,
            lastAlive: readText(item["lastAlive"], 64),
            checksLateSince: readText(item["checksLateSince"], 64),
            checksLastLateAt: readText(item["checksLastLateAt"], 64),
            checksLastLateDueAt: readText(item["checksLastLateDueAt"], 64),
            devicePollsLateSince: readText(item["devicePollsLateSince"], 64),
            devicePollsLastLateAt: readText(item["devicePollsLastLateAt"], 64),
            devicePollsLastLateDueAt: readText(
              item["devicePollsLastLateDueAt"],
              64,
            ),
            version: readText(item["version"], 100),
            replicaCount: readCount(item["replicaCount"]),
            unhealthyReplicaCount: readCount(item["unhealthyReplicaCount"]),
            load: readLoad(item["load"]),
            autoscaler:
              autoscaler && AUTOSCALERS.includes(autoscaler)
                ? (autoscaler as ProbeAutoscaler)
                : null,
            maxReplicas: maxReplicas > 0 ? maxReplicas : null,
            replicas:
              readList<ProbeReplicaFacts>(
                item["replicas"],
                (replica: JSONRecord): ProbeReplicaFacts | null => {
                  return ProbeReplicaFactsUtil.readFacts(replica);
                },
              ) || [],
          };
        },
      ),
      globalRunners: readList<FleetGlobalRunner>(
        value["globalRunners"],
        (item: JSONRecord): FleetGlobalRunner | null => {
          const id: string | null = readText(item["id"], 100);

          return id
            ? {
                id: id,
                name: readText(item["name"]) || id,
                lastAlive: readText(item["lastAlive"], 64),
                version: readText(item["version"], 100),
              }
            : null;
        },
      ),
    };
  }

  /*
   * The findings of OneUptime Health that name a global probe or Runner:
   * those whose id ends with its id (global-probe-release-<id>,
   * global-runner-silent-<id>, and the like), in the order they came.
   */
  public static getFindingsOf<T extends { id: string }>(
    memberId: string,
    findings: ReadonlyArray<T>,
  ): Array<T> {
    const id: string = memberId.trim().toLowerCase();

    if (!id) {
      return [];
    }

    return findings.filter((finding: T): boolean => {
      return finding.id.toLowerCase().endsWith(`-${id}`);
    });
  }
}
