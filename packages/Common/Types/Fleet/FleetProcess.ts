import { FLEET_ROLES, FleetRole, isFleetRole } from "./FleetRole";

/*
 * EVERY RUNNING ONEUPTIME PROCESS, WITH ITS ROLE, HOSTNAME AND VERSION
 * (#12796).
 *
 * Each process of the App image - the app, a worker, ingest, a telemetry
 * writer, the status pages - says every FLEET_PROCESS_REPORT_EVERY_MS that
 * it is running, and which release it runs, in one Valkey hash
 * (Server/Utils/Fleet/FleetProcessRegistry). The global probes say it with
 * each check-in and the global Runner with each heartbeat, which the app
 * process that takes them writes there. The support bundle and OneUptime
 * Health > Support Bundle list them, and say when they do not all run the
 * same release: a pod an upgrade left behind, or a probe never upgraded.
 *
 * A process that stops says so on its way out. One that stopped without
 * saying so - killed, crashed, its node lost - stops being listed as
 * running after FLEET_PROCESS_STALE_AFTER_MS, and is listed as having
 * stopped reporting for a day after it was last seen.
 */

export const FLEET_PROCESS_REPORT_EVERY_MS: number = 60 * 1000;

// Three reports missed: no longer running.
export const FLEET_PROCESS_STALE_AFTER_MS: number =
  3 * FLEET_PROCESS_REPORT_EVERY_MS;

// After a day unseen, a process is forgotten.
export const FLEET_PROCESS_FORGET_AFTER_MS: number = 24 * 60 * 60 * 1000;

// The most processes an answer lists, running and stopped each.
export const FLEET_PROCESS_MAX_LISTED: number = 500;

export const FLEET_PROCESS_MAX_HOSTNAME_LENGTH: number = 255;
export const FLEET_PROCESS_MAX_VERSION_LENGTH: number = 64;

export interface FleetProcess {
  role: FleetRole;
  // The pod's or the container's name: what `kubectl get pods` lists.
  hostname: string;
  // The OneUptime release it runs, as it says: null when it does not say.
  version: string | null;
  // The commit its image was built from: null when it does not say.
  gitSha: string | null;
  // When it started (ISO-8601, UTC): null when it does not say.
  startedAt: string | null;
  // When it last said it was running (ISO-8601, UTC).
  lastSeenAt: string;
}

// How many running processes run one release.
export interface FleetVersionCount {
  version: string;
  processes: number;
}

export enum FleetProcessSource {
  // Every process's, read from Valkey.
  Fleet = "fleet",
  // Valkey could not be read: the answering process alone.
  ThisProcess = "this-process",
}

export interface FleetProcessesAnswer {
  source: FleetProcessSource;
  // Why the answer is the answering process alone: null when it is not.
  unavailableReason: string | null;
  // Running: seen in the last FLEET_PROCESS_STALE_AFTER_MS.
  processes: Array<FleetProcess>;
  // Seen in the last day, not since: stopped without saying so.
  stoppedReporting: Array<FleetProcess>;
  // The releases the running processes run, the most common first.
  versions: Array<FleetVersionCount>;
  // The running processes do not all run one release.
  isMixedVersions: boolean;
  // More processes than FLEET_PROCESS_MAX_LISTED: the oldest are left out.
  isTruncated: boolean;
  reportEverySeconds: number;
  staleAfterSeconds: number;
}

const readBoundedText: (value: unknown, max: number) => string | null = (
  value: unknown,
  max: number,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const text: string = value.trim();

  if (!text) {
    return null;
  }

  return text.length > max ? text.substring(0, max) : text;
};

const readTime: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string" && typeof value !== "number") {
    return null;
  }

  const time: number =
    typeof value === "number" ? value : Date.parse(String(value));

  return Number.isFinite(time) && time > 0
    ? new Date(time).toISOString()
    : null;
};

/*
 * A process as a writer said it, or null for anything that is not one: a
 * value an older or newer release wrote, or one cut short.
 */
export const parseFleetProcess: (value: unknown) => FleetProcess | null = (
  value: unknown,
): FleetProcess | null => {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const record: Record<string, unknown> = value as Record<string, unknown>;
  const hostname: string | null = readBoundedText(
    record["hostname"],
    FLEET_PROCESS_MAX_HOSTNAME_LENGTH,
  );
  const lastSeenAt: string | null = readTime(record["lastSeenAt"]);

  if (!isFleetRole(record["role"]) || !hostname || !lastSeenAt) {
    return null;
  }

  return {
    role: record["role"],
    hostname,
    version: readBoundedText(
      record["version"],
      FLEET_PROCESS_MAX_VERSION_LENGTH,
    ),
    gitSha: readBoundedText(record["gitSha"], FLEET_PROCESS_MAX_VERSION_LENGTH),
    startedAt: readTime(record["startedAt"]),
    lastSeenAt,
  };
};

// By role, in the order a page lists them, then by hostname.
export const compareFleetProcesses: (
  left: FleetProcess,
  right: FleetProcess,
) => number = (left: FleetProcess, right: FleetProcess): number => {
  const byRole: number =
    FLEET_ROLES.indexOf(left.role) - FLEET_ROLES.indexOf(right.role);

  if (byRole !== 0) {
    return byRole;
  }

  return left.hostname.localeCompare(right.hostname);
};

const newestFirst: (left: FleetProcess, right: FleetProcess) => number = (
  left: FleetProcess,
  right: FleetProcess,
): number => {
  return Date.parse(right.lastSeenAt) - Date.parse(left.lastSeenAt);
};

/*
 * The answer for these processes at `nowMs`: the running ones and those
 * that stopped reporting in the last day, each at most
 * FLEET_PROCESS_MAX_LISTED (the most recently seen kept), and the releases
 * the running ones run. A process seen ahead of `nowMs` - a clock ahead of
 * this one - is running.
 */
export const summarizeFleetProcesses: (data: {
  processes: Array<FleetProcess>;
  nowMs: number;
  source: FleetProcessSource;
  unavailableReason: string | null;
}) => FleetProcessesAnswer = (data: {
  processes: Array<FleetProcess>;
  nowMs: number;
  source: FleetProcessSource;
  unavailableReason: string | null;
}): FleetProcessesAnswer => {
  const running: Array<FleetProcess> = [];
  const stopped: Array<FleetProcess> = [];

  for (const fleetProcess of data.processes) {
    const unseenForMs: number =
      data.nowMs - Date.parse(fleetProcess.lastSeenAt);

    if (unseenForMs <= FLEET_PROCESS_STALE_AFTER_MS) {
      running.push(fleetProcess);
    } else if (unseenForMs <= FLEET_PROCESS_FORGET_AFTER_MS) {
      stopped.push(fleetProcess);
    }
  }

  const isTruncated: boolean =
    running.length > FLEET_PROCESS_MAX_LISTED ||
    stopped.length > FLEET_PROCESS_MAX_LISTED;

  const listedRunning: Array<FleetProcess> = running
    .sort(newestFirst)
    .slice(0, FLEET_PROCESS_MAX_LISTED)
    .sort(compareFleetProcesses);
  const listedStopped: Array<FleetProcess> = stopped
    .sort(newestFirst)
    .slice(0, FLEET_PROCESS_MAX_LISTED);

  const counts: Map<string, number> = new Map<string, number>();

  for (const fleetProcess of running) {
    if (fleetProcess.version) {
      counts.set(
        fleetProcess.version,
        (counts.get(fleetProcess.version) || 0) + 1,
      );
    }
  }

  const versions: Array<FleetVersionCount> = Array.from(counts.entries())
    .map(([version, processes]: [string, number]): FleetVersionCount => {
      return { version, processes };
    })
    .sort((left: FleetVersionCount, right: FleetVersionCount): number => {
      return (
        right.processes - left.processes ||
        left.version.localeCompare(right.version)
      );
    });

  return {
    source: data.source,
    unavailableReason: data.unavailableReason,
    processes: listedRunning,
    stoppedReporting: listedStopped,
    versions,
    isMixedVersions: versions.length > 1,
    isTruncated,
    reportEverySeconds: FLEET_PROCESS_REPORT_EVERY_MS / 1000,
    staleAfterSeconds: FLEET_PROCESS_STALE_AFTER_MS / 1000,
  };
};
