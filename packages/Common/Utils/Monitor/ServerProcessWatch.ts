import { CheckOn, CriteriaFilter } from "../../Types/Monitor/CriteriaFilter";
import MonitorCriteriaInstance from "../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "../../Types/Monitor/MonitorStep";
import MonitorSteps from "../../Types/Monitor/MonitorSteps";
import {
  ServerProcess,
  WatchedProcesses,
} from "../../Types/Monitor/ServerMonitor/ServerMonitorResponse";

/*
 * THE PROCESSES A SERVER MONITOR'S PROCESS FILTERS NAME, AND WHAT A REPORT
 * SAYS OF THEM (#12655).
 *
 * The infrastructure agent details at most 100 processes in a report, the
 * ones using the most CPU, then memory. Judged on those alone, a filter
 * read an idle nginx on a busy host as stopped, and Is Not Executing fired
 * for a process that was running.
 *
 * So the agent is told what the monitor's filters name: when it starts, and
 * every 5 minutes after, OneUptime's answer to its key check carries the
 * names, command lines and PIDs (fromMonitorSteps). The agent looks for
 * them among every process it lists, adds a process it finds to the report,
 * and says in the report what it looked for (watchedProcesses). A filter
 * then judges a value it looked for on every process, and a value it did
 * not - added or changed less than 5 minutes ago - only where the report
 * can tell: it is running if a reported process has it, and unknown if
 * not, never stopped (findProcess). An agent that is never told sends no
 * watchedProcesses, and its report is judged as it always was.
 */

// A process filter's kind: what of a process its value is compared with.
export type ProcessFilterKind = "names" | "commands" | "pids";

/*
 * The most values of a kind an agent is asked to look for. Each one found
 * adds a process to every report.
 */
export const MAX_WATCHED_VALUES_PER_KIND: number = 50;

// Whether a process filter found its process, as the report can tell.
export enum ProcessPresence {
  Running = "Running",
  NotRunning = "NotRunning",
  // The agent did not look for the value among every process.
  Unknown = "Unknown",
}

export interface FoundProcess {
  presence: ProcessPresence;
  // The reported processes with the value.
  matches: Array<ServerProcess>;
}

export default class ServerProcessWatch {
  // The kind of a process filter, or undefined for any other filter.
  public static kindOf(
    checkOn: CheckOn | undefined,
  ): ProcessFilterKind | undefined {
    switch (checkOn) {
      case CheckOn.ServerProcessName:
        return "names";
      case CheckOn.ServerProcessCommand:
        return "commands";
      case CheckOn.ServerProcessPID:
        return "pids";
      default:
        return undefined;
    }
  }

  /*
   * A filter's value, or a process's name, command line or PID, as the two
   * are compared: trimmed, in lower case.
   */
  public static normalize(value: unknown): string {
    if (value === undefined || value === null) {
      return "";
    }

    return String(value).trim().toLowerCase();
  }

  // What of a process a filter of this kind compares.
  public static valueOf(
    process: ServerProcess,
    kind: ProcessFilterKind,
  ): string {
    switch (kind) {
      case "names":
        return ServerProcessWatch.normalize(process.name);
      case "commands":
        return ServerProcessWatch.normalize(process.command);
      case "pids":
        return ServerProcessWatch.normalize(process.pid);
    }
  }

  /*
   * What the monitor's process filters name, for its agent to look for:
   * each value once, of every criteria that is on, recovery filters
   * included.
   */
  public static fromMonitorSteps(
    monitorSteps: MonitorSteps | undefined,
  ): WatchedProcesses {
    const watched: Record<ProcessFilterKind, Array<string>> = {
      names: [],
      commands: [],
      pids: [],
    };

    const steps: Array<MonitorStep> =
      monitorSteps?.data?.monitorStepsInstanceArray || [];

    for (const step of steps) {
      const instances: Array<MonitorCriteriaInstance> =
        step?.data?.monitorCriteria?.data?.monitorCriteriaInstanceArray || [];

      for (const instance of instances) {
        if (!instance?.data || instance.data.isEnabled === false) {
          continue;
        }

        const filters: Array<CriteriaFilter> = [
          ...(instance.data.filters || []),
          ...(instance.data.recoveryFilters || []),
        ];

        for (const filter of filters) {
          const kind: ProcessFilterKind | undefined = ServerProcessWatch.kindOf(
            filter?.checkOn,
          );

          if (!kind) {
            continue;
          }

          const value: string = ServerProcessWatch.normalize(filter.value);

          if (
            value &&
            !watched[kind].includes(value) &&
            watched[kind].length < MAX_WATCHED_VALUES_PER_KIND
          ) {
            watched[kind].push(value);
          }
        }
      }
    }

    return watched;
  }

  /*
   * Whether the report's agent looked for this value among every process.
   * Undefined for an agent that looks for no value: one that is never told
   * what to look for.
   */
  public static lookedFor(input: {
    watched: WatchedProcesses | undefined;
    kind: ProcessFilterKind;
    value: string;
  }): boolean | undefined {
    if (!input.watched || typeof input.watched !== "object") {
      return undefined;
    }

    const values: unknown = input.watched[input.kind];

    if (!Array.isArray(values)) {
      return false;
    }

    return values.some((value: unknown): boolean => {
      return ServerProcessWatch.normalize(value) === input.value;
    });
  }

  /*
   * Whether a process with the value runs, as a report can tell:
   *
   *   - a reported process has it: running;
   *   - the agent looked for it among every process, and did not report one:
   *     not running;
   *   - the report lists every process the agent found: not running;
   *   - an agent that looks for no value - one that is never told what to,
   *     whose report is judged as reports always were: not running;
   *   - otherwise the value was not looked for - added to the monitor since
   *     the agent last asked - and a process outside the ones reported may
   *     have it: unknown.
   */
  public static findProcess(input: {
    processes: Array<ServerProcess>;
    watched: WatchedProcesses | undefined;
    // How many processes the agent found; undefined when not reported.
    processCount: number | undefined;
    kind: ProcessFilterKind;
    // The filter's value, normalized.
    value: string;
  }): FoundProcess {
    const matches: Array<ServerProcess> = input.processes.filter(
      (process: ServerProcess): boolean => {
        return ServerProcessWatch.valueOf(process, input.kind) === input.value;
      },
    );

    if (matches.length > 0) {
      return { presence: ProcessPresence.Running, matches: matches };
    }

    const lookedFor: boolean | undefined = ServerProcessWatch.lookedFor({
      watched: input.watched,
      kind: input.kind,
      value: input.value,
    });

    const listsEveryProcess: boolean =
      typeof input.processCount === "number" &&
      input.processes.length >= input.processCount;

    if (lookedFor === false && !listsEveryProcess) {
      return { presence: ProcessPresence.Unknown, matches: [] };
    }

    return { presence: ProcessPresence.NotRunning, matches: [] };
  }
}
