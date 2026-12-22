/*
 * WHICH QUEUES A SERVER TAKES JOBS FROM (WORKER_QUEUES, #12914).
 *
 * Every OneUptime process that ran queue workers took jobs from every
 * queue. So the processes that page the on-call (WorkerCritical) and open
 * incidents from the probes' results (MonitorIngest) also decoded,
 * transformed and stored the bulk telemetry, on the same event loop and
 * CPU: in an incident storm, which floods telemetry too, incidents opened
 * late and pages went out late, though paging had a queue of its own.
 *
 * WORKER_QUEUES names the queues a process takes jobs from, separated by
 * commas, in any case:
 *
 *   - unset or empty: its role's. The critical workers
 *     (APP_ROLE=critical-worker) take the critical queues
 *     (CRITICAL_WORKER_QUEUES), and every other process every queue, as
 *     before;
 *   - "all": every queue;
 *   - "critical": the critical queues;
 *   - a queue's name, such as Telemetry: that queue;
 *   - any of these after a "-": not those. A list of only these starts from
 *     the role's queues, so "-critical" is every queue but the critical
 *     ones, and so is every queue a later release adds: what the app and the
 *     worker containers or pods are given beside critical workers.
 *
 * An entry that names no queue is left out, and the process says so as it
 * starts (unknown): a queue a later release renamed must not stop a server
 * from starting.
 *
 * The critical queues: on-call paging, escalations and heartbeat checks
 * (WorkerCritical), the probes' and incoming requests' results
 * (MonitorIngest), the telemetry monitors' evaluations
 * (TelemetryMonitorEvaluation), and a new incident's or alert's follow-up,
 * which pages when the server that created it stopped first
 * (RecordCreatedFollowUp). Subscriber notifications (WorkerNotifications)
 * stay with the other workers: a fan-out to a hundred thousand subscribers
 * must not hold up paging (#11749).
 *
 * Pure, and imports nothing: the server reads it
 * (Server/Infrastructure/WorkerQueues), OneUptime Health too, and the ops
 * tests load it as it is. Queue names are the server's QueueName values,
 * which this cannot import.
 */

// The role of the critical workers' processes (APP_ROLE).
export const CRITICAL_WORKER_APP_ROLE: string = "critical-worker";

// The queues the critical workers take jobs from, the most urgent first.
export const CRITICAL_WORKER_QUEUES: ReadonlyArray<string> = [
  "WorkerCritical",
  "MonitorIngest",
  "TelemetryMonitorEvaluation",
  "RecordCreatedFollowUp",
];

// Every queue.
export const WORKER_QUEUES_ALL: string = "all";

// The critical queues (CRITICAL_WORKER_QUEUES).
export const WORKER_QUEUES_CRITICAL: string = "critical";

// Before an entry: not those queues.
export const WORKER_QUEUES_EXCLUDE: string = "-";

// What the app and worker processes are given beside critical workers.
export const WORKER_QUEUES_ALL_BUT_CRITICAL: string = `${WORKER_QUEUES_EXCLUDE}${WORKER_QUEUES_CRITICAL}`;

export interface WorkerQueuesSetting {
  // The queues the process takes jobs from, in the order of allQueues.
  queues: Array<string>;
  // The queues it takes none from, in the same order.
  leftOut: Array<string>;
  // The entries that name no queue, as written.
  unknown: Array<string>;
  // Whether WORKER_QUEUES named anything: false when the role decides.
  isSet: boolean;
  /*
   * The critical queues the setting leaves to the critical workers: those
   * it names after a "-", as "-critical" does. OneUptime Health names the
   * critical workers' settings for these.
   */
  leftToCriticalWorkers: Array<string>;
}

// The queues an entry names, or null when it names none.
function queuesOfEntry(
  entry: string,
  allQueues: ReadonlyArray<string>,
): Array<string> | null {
  const name: string = entry.toLowerCase();

  if (name === WORKER_QUEUES_ALL) {
    return [...allQueues];
  }

  if (name === WORKER_QUEUES_CRITICAL) {
    return allQueues.filter((queue: string): boolean => {
      return CRITICAL_WORKER_QUEUES.includes(queue);
    });
  }

  const queue: string | undefined = allQueues.find(
    (candidate: string): boolean => {
      return candidate.toLowerCase() === name;
    },
  );

  return queue ? [queue] : null;
}

// Whether a process of this role is a critical worker.
export function isCriticalWorkerRole(role: string | undefined): boolean {
  return (role || "").trim().toLowerCase() === CRITICAL_WORKER_APP_ROLE;
}

/*
 * The queues a process takes jobs from: what WORKER_QUEUES names, or its
 * role's queues when it names nothing. `allQueues` is every queue there is,
 * in the order the answer keeps.
 */
export function readWorkerQueues(data: {
  value: string | undefined;
  role: string | undefined;
  allQueues: ReadonlyArray<string>;
}): WorkerQueuesSetting {
  const roleQueues: Array<string> = isCriticalWorkerRole(data.role)
    ? (queuesOfEntry(WORKER_QUEUES_CRITICAL, data.allQueues) as Array<string>)
    : [...data.allQueues];

  const entries: Array<string> = (data.value || "")
    .split(",")
    .map((entry: string): string => {
      return entry.trim();
    })
    .filter((entry: string): boolean => {
      return entry.length > 0;
    });

  const named: Set<string> = new Set<string>();
  const excluded: Set<string> = new Set<string>();
  const unknown: Array<string> = [];
  let isIncluding: boolean = false;
  let isAnyKnown: boolean = false;

  for (const entry of entries) {
    const isExclusion: boolean = entry.startsWith(WORKER_QUEUES_EXCLUDE);
    const queues: Array<string> | null = queuesOfEntry(
      isExclusion ? entry.slice(WORKER_QUEUES_EXCLUDE.length).trim() : entry,
      data.allQueues,
    );

    if (!queues) {
      unknown.push(entry);
      continue;
    }

    isAnyKnown = true;

    for (const queue of queues) {
      (isExclusion ? excluded : named).add(queue);
    }

    if (!isExclusion) {
      isIncluding = true;
    }
  }

  /*
   * Nothing it knows: the role decides, as when it is unset, so a setting
   * whose every queue a later release renamed still works the queues.
   */
  const base: ReadonlyArray<string> = isIncluding
    ? data.allQueues.filter((queue: string): boolean => {
        return named.has(queue);
      })
    : roleQueues;

  const queues: Array<string> = base.filter((queue: string): boolean => {
    return !excluded.has(queue);
  });

  return {
    queues: queues,
    leftOut: data.allQueues.filter((queue: string): boolean => {
      return !queues.includes(queue);
    }),
    unknown: unknown,
    isSet: isAnyKnown,
    leftToCriticalWorkers: data.allQueues.filter((queue: string): boolean => {
      return CRITICAL_WORKER_QUEUES.includes(queue) && excluded.has(queue);
    }),
  };
}

/*
 * The critical queues this install leaves to critical workers, as a
 * process sees it from its own settings: on a critical worker the queues
 * it takes; on any other process those its WORKER_QUEUES leaves to them
 * ("-critical"). Empty when it cannot tell of any: OneUptime Health then
 * words every queue's fix as before.
 */
export function readCriticalWorkerQueues(data: {
  value: string | undefined;
  role: string | undefined;
  allQueues: ReadonlyArray<string>;
}): Array<string> {
  const setting: WorkerQueuesSetting = readWorkerQueues(data);

  return isCriticalWorkerRole(data.role)
    ? setting.queues
    : setting.leftToCriticalWorkers;
}
