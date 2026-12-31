/*
 * WHAT VCENTER ITSELF REPORTS AS WRONG ON ONE OF ITS OBJECTS (#21623).
 *
 * vCenter marks an object red or yellow for two reasons: an alarm that is
 * triggered on it ("Host hardware power status"), or a configuration issue
 * ("SSH for the host has been enabled"). A problem is either of the two; a
 * configuration issue is never called an alarm.
 *
 * What a row of the inventory (VMwareResource) knows depends on what
 * collects its vCenter:
 *
 *   - a probe reads each problem by name, with since when and whether
 *     somebody acknowledged it: `problems` lists them, and the two counts
 *     are the list's;
 *   - the VMware agent is told how many alarms a host or a datastore has,
 *     never their names: only the counts are set;
 *   - an agent or a probe from before that says nothing per object: all
 *     three are empty, and only the datacenter's row counts the hosts, VMs
 *     and clusters vCenter marks.
 *
 * Empty is "not told", never "nothing is wrong": 0 is.
 */

export enum VMwareProblemType {
  Alarm = "alarm",
  ConfigurationIssue = "configuration-issue",
}

export enum VMwareProblemSeverity {
  // Red in vCenter.
  Critical = "critical",
  // Yellow in vCenter.
  Warning = "warning",
}

export interface VMwareProblem {
  type: VMwareProblemType;
  severity: VMwareProblemSeverity;
  /*
   * The alarm's name, or vCenter's own message for a configuration issue:
   * as vCenter writes it, never translated.
   */
  name: string;
  startedAt: Date | null;
  // Somebody acknowledged the alarm in vCenter. It is still triggered.
  isAcknowledged: boolean;
  /*
   * vCenter's own name of an alarm it comes with, the same in every language
   * and after a rename ("alarm.HostCPUUsageAlarm"); null for an alarm
   * somebody defined.
   */
  systemName: string | null;
}

/*
 * The alarms vCenter comes with that say what OneUptime says of the same
 * object by its own rules, so a page never says it twice.
 */
export enum VMwareDefaultAlarm {
  HostConnectionAndPowerState = "alarm.HostConnectionStateAlarm",
  HostConnectionFailure = "alarm.HostConnectivityAlarm",
  VSphereHaHostStatus = "alarm.HAhostStatus",
  HostCpuUsage = "alarm.HostCPUUsageAlarm",
  HostMemoryUsage = "alarm.HostMemoryUsageAlarm",
  DatastoreUsageOnDisk = "alarm.DatastoreDiskUsageAlarm",
}

function readText(value: unknown): string | null {
  return typeof value === "string" && value.trim() ? value.trim() : null;
}

function readDate(value: unknown): Date | null {
  if (value === null || value === undefined || value === "") {
    return null;
  }
  const date: Date = value instanceof Date ? value : new Date(String(value));
  return Number.isNaN(date.getTime()) ? null : date;
}

const SEVERITY_RANK: Record<VMwareProblemSeverity, number> = {
  [VMwareProblemSeverity.Critical]: 0,
  [VMwareProblemSeverity.Warning]: 1,
};

const TYPE_RANK: Record<VMwareProblemType, number> = {
  [VMwareProblemType.Alarm]: 0,
  [VMwareProblemType.ConfigurationIssue]: 1,
};

/*
 * The worst first: critical before warning, an alarm before a configuration
 * issue, one nobody acknowledged before one somebody did, and then the one
 * that began last.
 */
function compareProblems(a: VMwareProblem, b: VMwareProblem): number {
  return (
    SEVERITY_RANK[a.severity] - SEVERITY_RANK[b.severity] ||
    TYPE_RANK[a.type] - TYPE_RANK[b.type] ||
    Number(a.isAcknowledged) - Number(b.isAcknowledged) ||
    (b.startedAt?.getTime() ?? 0) - (a.startedAt?.getTime() ?? 0) ||
    a.name.localeCompare(b.name)
  );
}

/*
 * The problems a row holds, the worst first. Whatever is not one - a row
 * from before #21623 holds none - is left out.
 */
export function readVMwareProblems(value: unknown): Array<VMwareProblem> {
  let list: unknown = value;

  if (typeof list === "string") {
    try {
      list = JSON.parse(list);
    } catch {
      return [];
    }
  }

  if (!Array.isArray(list)) {
    return [];
  }

  const problems: Array<VMwareProblem> = [];

  for (const entry of list) {
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
      continue;
    }
    const raw: Record<string, unknown> = entry as Record<string, unknown>;
    const name: string | null = readText(raw["name"]);
    if (
      !name ||
      !Object.values(VMwareProblemSeverity).includes(
        raw["severity"] as VMwareProblemSeverity,
      ) ||
      !Object.values(VMwareProblemType).includes(
        raw["type"] as VMwareProblemType,
      )
    ) {
      continue;
    }
    problems.push({
      type: raw["type"] as VMwareProblemType,
      severity: raw["severity"] as VMwareProblemSeverity,
      name: name,
      startedAt: readDate(raw["startedAt"]),
      isAcknowledged: raw["isAcknowledged"] === true,
      systemName: readText(raw["systemName"]),
    });
  }

  return problems.sort(compareProblems);
}

function readCount(value: unknown): number | null {
  if (value === null || value === undefined || value === "") {
    return null;
  }
  const count: number = Number(value);
  return Number.isFinite(count) ? Math.max(0, Math.trunc(count)) : null;
}

/*
 * What a row tells of vCenter's problems on its object: how many of each
 * severity, and each by name where that is known.
 */
export interface VMwareProblemReport {
  criticalCount: number;
  warningCount: number;
  /*
   * The worst first; null when only the counts are told, as the VMware agent
   * does. Never null while both counts are 0: there is nothing to name. A row
   * keeps the worst of very many, so the counts can be more than its list.
   */
  problems: Array<VMwareProblem> | null;
}

// Null when what collects the vCenter tells nothing about this object.
export function readVMwareProblemReport(row: {
  criticalProblemCount?: unknown;
  warningProblemCount?: unknown;
  problems?: unknown;
}): VMwareProblemReport | null {
  const problems: Array<VMwareProblem> = readVMwareProblems(row.problems);
  const criticalCount: number | null = readCount(row.criticalProblemCount);
  const warningCount: number | null = readCount(row.warningProblemCount);

  if (problems.length > 0) {
    const criticalListed: number = problems.filter(
      (problem: VMwareProblem): boolean => {
        return problem.severity === VMwareProblemSeverity.Critical;
      },
    ).length;
    return {
      criticalCount: Math.max(criticalListed, criticalCount ?? 0),
      warningCount: Math.max(
        problems.length - criticalListed,
        warningCount ?? 0,
      ),
      problems: problems,
    };
  }

  if (criticalCount === null && warningCount === null) {
    return null;
  }

  return {
    criticalCount: criticalCount ?? 0,
    warningCount: warningCount ?? 0,
    problems: (criticalCount ?? 0) + (warningCount ?? 0) === 0 ? [] : null,
  };
}
