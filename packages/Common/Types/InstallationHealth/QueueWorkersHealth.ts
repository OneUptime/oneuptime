import { translationKey } from "../Translator";
import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";
import {
  QUEUE_JOBS_ON_QUICKSTART,
  QueueJobsRunBy,
} from "../InstanceCapacity/QueueWait";
import { InstallKindWords } from "./InstallKindWords";
import { InstallationHealthQueueFailures } from "./QueueJobFailuresHealth";

/*
 * WHETHER ANYTHING WORKS THE QUEUES, AS RULES (#12927).
 *
 * The facts the server reads of each queue (Server/Infrastructure/
 * QueueLiveness) - how many workers take its jobs, and how many of its
 * scheduled jobs are overdue - and of OneUptime's own checks, and what
 * InstallationHealth makes of them:
 *
 *   - a queue no server works (workers === 0) is named, whatever waits in
 *     it: with no worker, BullMQ never moves a scheduled job's run to the
 *     wait list, so a scheduled-job queue shows nothing waiting. Something
 *     to fix when WorkerCritical (on-call paging, escalations, heartbeat
 *     checks) or WorkerNotifications is among them, worth a look for the
 *     rest. A queue whose workers could not be counted (null: a Valkey that
 *     refuses CLIENT LIST) is never said to have none;
 *   - a queue that has workers, or whose workers could not be counted,
 *     with scheduled jobs overdue: the servers that work it stopped taking
 *     its jobs. Worth a look;
 *   - OneUptime's own checks - master admins' alerts and the capacity
 *     emails - that have not run for OWN_CHECKS_LATE_AFTER_MS: something
 *     to fix, since nothing else would say so;
 *   - who works the queues on this install, for each finding's fix: the
 *     app itself, or worker containers or pods of their own, and, for the
 *     critical queues the install leaves to them, critical workers (#12914).
 *     The standalone quickstart (compose.quickstart.yml, #13059) runs none
 *     of those: its app works every queue unless its .env says otherwise
 *     (DISABLE_QUEUE_WORKERS, WORKER_QUEUES, TELEMETRY_WRITER_URL), so its
 *     fixes give the queues back to the app, in its own steps.
 *
 * Pure, with no Node or browser APIs. Queue names are written here as the
 * server's QueueName values, which this cannot import.
 */

// On-call paging, escalations, heartbeat checks, SLA checks (Workers/Utils/Cron's CRITICAL_CRON_JOB_NAMES).
export const PAGING_QUEUE: string = "WorkerCritical";

// Subscriber notifications, reports and digests (NOTIFICATION_CRON_JOB_NAMES).
export const NOTIFICATIONS_QUEUE: string = "WorkerNotifications";

// The queue every other scheduled job runs on, OneUptime's own checks among them.
export const SCHEDULED_JOBS_QUEUE: string = "Worker";

// The queue whose jobs the telemetry writers insert, when there are some.
export const TELEMETRY_QUEUE: string = "Telemetry";

// The order queues are named in: what a stop hurts most first, then as read.
const QUEUE_NAMING_ORDER: ReadonlyArray<string> = [
  PAGING_QUEUE,
  NOTIFICATIONS_QUEUE,
  SCHEDULED_JOBS_QUEUE,
  "RecordCreatedFollowUp",
  "MonitorIngest",
];

/*
 * One of OneUptime's own checks that has not run for this long is late: it
 * runs every five minutes, so three runs were missed.
 */
export const OWN_CHECKS_LATE_AFTER_MS: number = 15 * 60 * 1000;

// A queue, as the doctor reads it.
export interface InstallationHealthQueue {
  name: string;
  waiting: number;
  /*
   * The workers connected to take its jobs; null when Valkey would not say
   * (CLIENT LIST refused), left out by a reader that does not count them.
   */
  workers?: number | null | undefined;
  /*
   * Its scheduled jobs more than five minutes past their time; null when
   * they could not be counted, left out by a reader that does not count them.
   */
  overdue?: number | null | undefined;
  /*
   * Its jobs that failed in the last hour, counted by name (#12932,
   * QueueJobFailuresHealth); null when they could not be read, left out
   * by a reader that does not count them.
   */
  failures?: InstallationHealthQueueFailures | null | undefined;
  /*
   * The failed jobs it keeps, however old (#12933): the audit log's hold
   * entries ClickHouse never stored. Null when they could not be counted,
   * left out by a reader that does not count them.
   */
  failed?: number | null | undefined;
}

// Who works the queues on this install, for the fixes: read from the answering server.
export interface InstallationHealthQueueWorkers {
  installKind: ServerInstallKind;
  /*
   * The queues the answering server built a worker for: none when it runs
   * with DISABLE_QUEUE_WORKERS=true and leaves them to worker containers
   * or pods.
   */
  queuesWorkedHere: Array<string>;
  // On Kubernetes, the worker pods' deployment, when the server can tell it (<release>-worker).
  workerDeployment?: string | null | undefined;
  /*
   * The critical queues the install leaves to critical workers of their
   * own (WORKER_QUEUES=-critical, #12914), whose findings' fixes name the
   * critical workers. Empty or left out: none.
   */
  criticalWorkerQueues?: Array<string> | undefined;
  // On Kubernetes, the critical worker pods' deployment, when the server can tell it (<release>-critical-worker).
  criticalWorkerDeployment?: string | null | undefined;
  // The workers hand telemetry inserts to a telemetry writer tier (TELEMETRY_WRITER_URL).
  hasTelemetryWriters?: boolean | undefined;
}

/*
 * OneUptime's own checks that are late (OWN_CHECKS_LATE_AFTER_MS), each
 * since when (ISO): the time of its last run, or, when none was recorded,
 * when the answering server started. Null when it ran in time.
 */
export interface InstallationHealthOwnChecks {
  // Telling master admins when email, probes, Valkey or PostgreSQL fail (ServerAlerts:TellMasterAdmins).
  alertsLateSince: string | null;
  // The emails that say the server runs out of room (InstanceHealth:EvaluateInstanceCapacity).
  capacityLateSince: string | null;
}

/*
 * What stops with the queues no server works, by the most important of
 * them: their finding's words.
 */
export const INSTALLATION_HEALTH_NO_QUEUE_WORKERS_WORDS: Readonly<{
  paging: string;
  notifications: string;
  other: string;
}> = {
  paging: translationKey(
    "No server takes jobs from these queues: {{queues}}. On-call paging, escalations and heartbeat checks are not running.",
  ),
  notifications: translationKey(
    "No server takes jobs from these queues: {{queues}}. Subscriber notifications, reports and digests are not sent.",
  ),
  other: translationKey(
    "No server takes jobs from these queues: {{queues}}. Their jobs wait, and none runs.",
  ),
};

/*
 * How to have a server work the queues again, for the install: the worker
 * containers of the scale overlay on Docker Compose, the worker pods on
 * Kubernetes, the critical workers when the queues are the ones the
 * install leaves to them (#12914), this server itself when it built a
 * worker for one of them, or, while the server cannot tell how it was
 * installed, each way named. The standalone quickstart runs no worker or
 * critical worker containers (#13059): its fix gives the queues back to
 * its app, in the .env beside compose.quickstart.yml. Its app working
 * them yet not connected reads `worksHere`, which holds there as it is.
 */
export const INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX: Readonly<{
  dockerCompose: string;
  kubernetes: string;
  quickstart: string;
  criticalWorkersOnDockerCompose: string;
  criticalWorkersOnKubernetes: string;
  criticalWorkersOnQuickstart: string;
  criticalWorkers: string;
  worksHere: string;
  unknown: string;
}> = {
  dockerCompose: translationKey(
    "In config.env, set DISABLE_QUEUE_WORKERS=false so the app works the queues itself, or set COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml and COMPOSE_PROFILES=worker to run the worker containers. Then run npm start.",
  ),
  kubernetes: translationKey(
    "The worker pods work the queues here (worker.enabled), and none of them takes jobs. See why with kubectl get pods -l app={{workerDeployment}} and kubectl logs deploy/{{workerDeployment}}.",
  ),
  // The quickstart's app is the one server there that can work them (QueueWait).
  quickstart: QUEUE_JOBS_ON_QUICKSTART[QueueJobsRunBy.Workers],
  // Each queue without a worker is one the critical workers take (#12914).
  criticalWorkersOnDockerCompose: translationKey(
    "WORKER_QUEUES in config.env leaves these queues to the critical-worker containers, and none of them takes jobs. Check that COMPOSE_PROFILES in config.env names critical-worker, run npm start, and read their log with npm run logs --services=critical-worker.",
  ),
  criticalWorkersOnKubernetes: translationKey(
    "The critical worker pods work these queues here (criticalWorker.enabled), and none of them takes jobs. See why with kubectl get pods -l app={{criticalWorkerDeployment}} and kubectl logs deploy/{{criticalWorkerDeployment}}.",
  ),
  // WORKER_QUEUES in the quickstart's .env, with no critical workers to take them (QueueWait).
  criticalWorkersOnQuickstart:
    QUEUE_JOBS_ON_QUICKSTART[QueueJobsRunBy.CriticalWorkers],
  criticalWorkers: translationKey(
    "WORKER_QUEUES leaves these queues to critical workers of their own, and none of them takes jobs. Start them, such as the critical-worker containers (COMPOSE_PROFILES=critical-worker) or the critical worker pods (criticalWorker.enabled in the Helm values), and read their log for why they stopped.",
  ),
  worksHere: translationKey(
    'This server works these queues itself, yet none of its workers is connected to Valkey. Restart OneUptime, and read its log for "Queue worker error".',
  ),
  unknown: translationKey(
    "Start a server that works the queues: one without DISABLE_QUEUE_WORKERS=true, such as the worker containers (COMPOSE_PROFILES=worker) or the worker pods (worker.enabled in the Helm values), and read its log for why it stopped.",
  ),
};

/*
 * The fix of the queues no server works while the server did not say who
 * works them, beside `unknown`, which names each install's way (the
 * catalogue's fix, `fixOn` beside it): the quickstart's own (#13059).
 * Docker Compose and Kubernetes read `unknown`, as before.
 */
export const INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX_ON: InstallKindWords = {
  [ServerInstallKind.DockerComposeQuickstart]:
    INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.quickstart,
};

// How many scheduled jobs are overdue: "1 scheduled job", "12 scheduled jobs".
export const INSTALLATION_HEALTH_SCHEDULED_JOBS: Readonly<{
  one: string;
  other: string;
}> = {
  one: translationKey("{{count}} scheduled job"),
  other: translationKey("{{count}} scheduled jobs"),
};

/*
 * A backlog's fix, by who works the queue on this install: this server
 * itself, as on a stock install; the worker containers or pods; the
 * critical workers, for a critical queue the install leaves to them
 * (#12914); or, for telemetry, the telemetry writers the workers hand its
 * inserts to. The standalone quickstart runs no worker, critical worker or
 * telemetry writer containers (#13059): its own words give the server's
 * memory and CPU to its app, or give it back the queue its .env took from
 * it, as Capacity's setting says there (QueueWait).
 */
export const INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX: Readonly<{
  worksHere: string;
  workerTier: string;
  criticalWorkers: string;
  telemetryWriters: string;
  worksHereOnQuickstart: string;
  workerTierOnQuickstart: string;
  criticalWorkersOnQuickstart: string;
  telemetryWritersOnQuickstart: string;
}> = {
  worksHere: translationKey(
    "This server works the queue itself: give it more memory and CPU, or move the queues to worker containers or pods of their own, and read its log for jobs that keep failing.",
  ),
  workerTier: translationKey(
    "The worker containers or pods work the queue: give them more memory and CPU, or run more of them (WORKER_REPLICAS on Docker Compose, worker.replicaCount in the Helm values), and read their log for jobs that keep failing.",
  ),
  criticalWorkers: translationKey(
    "The critical workers work the queue: give them more memory and CPU, or run more of them (CRITICAL_WORKER_REPLICAS on Docker Compose, criticalWorker.replicaCount in the Helm values), and read their log for jobs that keep failing.",
  ),
  telemetryWriters: translationKey(
    "The workers hand this queue's telemetry to the telemetry writers, which insert it into ClickHouse: run more of them (TELEMETRY_WRITER_REPLICAS on Docker Compose, telemetryWriter.replicaCount in the Helm values), and give the workers more memory and CPU.",
  ),
  worksHereOnQuickstart: QUEUE_JOBS_ON_QUICKSTART[QueueJobsRunBy.App],
  // A queue its app does not work: DISABLE_QUEUE_WORKERS or WORKER_QUEUES in its .env.
  workerTierOnQuickstart: QUEUE_JOBS_ON_QUICKSTART[QueueJobsRunBy.Workers],
  criticalWorkersOnQuickstart:
    QUEUE_JOBS_ON_QUICKSTART[QueueJobsRunBy.CriticalWorkers],
  // TELEMETRY_WRITER_URL in its .env, though it runs no telemetry writers.
  telemetryWritersOnQuickstart: translationKey(
    "The app hands this queue's telemetry to the telemetry writers at TELEMETRY_WRITER_URL, which insert it into ClickHouse. The quickstart runs no telemetry writers: remove TELEMETRY_WRITER_URL from .env beside compose.quickstart.yml so the app inserts it itself, then run docker compose -f compose.quickstart.yml up -d.",
  ),
};

// The capacity emails alone are late: master admins' alerts still go out.
export const INSTALLATION_HEALTH_OWN_CHECKS_CAPACITY_WORDS: string =
  translationKey(
    "OneUptime's capacity check has not run since {{time}}, so no email warns before this server runs out of room.",
  );

// What the rules make of the queues, before any finding is worded.
export interface QueueWorkersVerdict {
  // The queues no server works, the ones a stop hurts most first.
  withoutWorkers: Array<string>;
  // The queue with the most overdue scheduled jobs among those that have workers, or whose workers are unknown.
  overdue: { name: string; count: number } | null;
}

const isCount: (value: unknown) => value is number = (
  value: unknown,
): value is number => {
  return typeof value === "number" && Number.isFinite(value) && value >= 0;
};

export default class QueueWorkersHealthUtil {
  public static judge(
    queues: ReadonlyArray<InstallationHealthQueue>,
  ): QueueWorkersVerdict {
    const withoutWorkers: Array<string> = [];
    let overdue: { name: string; count: number } | null = null;

    for (const queue of queues) {
      if (queue.workers === 0) {
        withoutWorkers.push(queue.name);
        continue;
      }

      const count: number = isCount(queue.overdue) ? queue.overdue : 0;

      if (count > 0 && (!overdue || count > overdue.count)) {
        overdue = { name: queue.name, count };
      }
    }

    return {
      withoutWorkers: QueueWorkersHealthUtil.inNamingOrder(withoutWorkers),
      overdue,
    };
  }

  // The queues, the ones a stop hurts most first, the rest as read.
  public static inNamingOrder(names: ReadonlyArray<string>): Array<string> {
    const rank: (name: string) => number = (name: string): number => {
      const index: number = QUEUE_NAMING_ORDER.indexOf(name);
      return index === -1 ? QUEUE_NAMING_ORDER.length : index;
    };

    return names
      .map((name: string, index: number): { name: string; index: number } => {
        return { name, index };
      })
      .sort(
        (
          a: { name: string; index: number },
          b: { name: string; index: number },
        ): number => {
          return rank(a.name) - rank(b.name) || a.index - b.index;
        },
      )
      .map((entry: { name: string }): string => {
        return entry.name;
      });
  }

  /*
   * Whether every queue's workers and overdue scheduled jobs were read:
   * only then can anything say the queues are moving.
   */
  public static isChecked(
    queues: ReadonlyArray<InstallationHealthQueue>,
  ): boolean {
    return (
      queues.length > 0 &&
      queues.every((queue: InstallationHealthQueue): boolean => {
        return isCount(queue.workers) && isCount(queue.overdue);
      })
    );
  }

  /*
   * What stops with the queues no server works, by the most important of
   * them, and whether that is something to fix: paging or notifications.
   */
  public static getNoWorkersWords(withoutWorkers: ReadonlyArray<string>): {
    words: string;
    isFix: boolean;
  } {
    if (withoutWorkers.includes(PAGING_QUEUE)) {
      return {
        words: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_WORDS.paging,
        isFix: true,
      };
    }

    if (withoutWorkers.includes(NOTIFICATIONS_QUEUE)) {
      return {
        words: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_WORDS.notifications,
        isFix: true,
      };
    }

    return {
      words: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_WORDS.other,
      isFix: false,
    };
  }

  /*
   * The fix, and the values it names, for this install; null while the
   * server did not say who works its queues: the catalogue's own fix then,
   * except on the standalone quickstart (`installKind`, #13059), whose app
   * is the one server there that can work them: its own fix. When the
   * answering server built a worker for one of the queues, that worker is
   * the one that is not connected. When each of the queues is one the
   * install leaves to critical workers, those are the ones that stopped
   * (#12914).
   */
  public static getNoWorkersFix(
    queueWorkers: InstallationHealthQueueWorkers | null | undefined,
    withoutWorkers: ReadonlyArray<string>,
    installKind?: ServerInstallKind | null | undefined,
  ): { fix: string; values: Record<string, string> } | null {
    if (!queueWorkers) {
      return installKind === ServerInstallKind.DockerComposeQuickstart
        ? {
            fix: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.quickstart,
            values: {},
          }
        : null;
    }

    const isWorkedHere: boolean = withoutWorkers.some(
      (queueName: string): boolean => {
        return queueWorkers.queuesWorkedHere.includes(queueName);
      },
    );

    if (isWorkedHere) {
      return {
        fix: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.worksHere,
        values: {},
      };
    }

    if (
      withoutWorkers.length > 0 &&
      withoutWorkers.every((queueName: string): boolean => {
        return QueueWorkersHealthUtil.isLeftToCriticalWorkers(
          queueWorkers,
          queueName,
        );
      })
    ) {
      return QueueWorkersHealthUtil.getNoCriticalWorkersFix(queueWorkers);
    }

    switch (queueWorkers.installKind) {
      case ServerInstallKind.DockerCompose:
        return {
          fix: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.dockerCompose,
          values: {},
        };
      case ServerInstallKind.Kubernetes:
        return {
          fix: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.kubernetes,
          values: {
            workerDeployment:
              (queueWorkers.workerDeployment || "").trim() ||
              "<release>-worker",
          },
        };
      case ServerInstallKind.DockerComposeQuickstart:
        return {
          fix: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.quickstart,
          values: {},
        };
      default:
        return {
          fix: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.unknown,
          values: {},
        };
    }
  }

  // The critical workers' fix, for the install, when none of them takes jobs (#12914).
  private static getNoCriticalWorkersFix(
    queueWorkers: InstallationHealthQueueWorkers,
  ): { fix: string; values: Record<string, string> } {
    switch (queueWorkers.installKind) {
      case ServerInstallKind.DockerCompose:
        return {
          fix: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.criticalWorkersOnDockerCompose,
          values: {},
        };
      case ServerInstallKind.Kubernetes:
        return {
          fix: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.criticalWorkersOnKubernetes,
          values: {
            criticalWorkerDeployment:
              (queueWorkers.criticalWorkerDeployment || "").trim() ||
              "<release>-critical-worker",
          },
        };
      // The quickstart runs no critical workers: WORKER_QUEUES in its .env leaves the queues to none (#13059).
      case ServerInstallKind.DockerComposeQuickstart:
        return {
          fix: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.criticalWorkersOnQuickstart,
          values: {},
        };
      default:
        return {
          fix: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.criticalWorkers,
          values: {},
        };
    }
  }

  // Whether the install leaves this queue to critical workers of their own (#12914).
  public static isLeftToCriticalWorkers(
    queueWorkers: InstallationHealthQueueWorkers | null | undefined,
    queueName: string,
  ): boolean {
    return Boolean(queueWorkers?.criticalWorkerQueues?.includes(queueName));
  }

  /*
   * A backlog's fix, by who works `queueName` here, in the standalone
   * quickstart's own words on it (#13059); null while the server did not
   * say: the catalogue's fix, which holds on every install.
   */
  public static getBacklogFix(
    queueWorkers: InstallationHealthQueueWorkers | null | undefined,
    queueName: string,
  ): string | null {
    if (!queueWorkers) {
      return null;
    }

    const isQuickstart: boolean =
      queueWorkers.installKind === ServerInstallKind.DockerComposeQuickstart;

    if (queueName === TELEMETRY_QUEUE && queueWorkers.hasTelemetryWriters) {
      return isQuickstart
        ? INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.telemetryWritersOnQuickstart
        : INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.telemetryWriters;
    }

    if (queueWorkers.queuesWorkedHere.includes(queueName)) {
      return isQuickstart
        ? INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.worksHereOnQuickstart
        : INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.worksHere;
    }

    if (
      QueueWorkersHealthUtil.isLeftToCriticalWorkers(queueWorkers, queueName)
    ) {
      return isQuickstart
        ? INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.criticalWorkersOnQuickstart
        : INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.criticalWorkers;
    }

    return isQuickstart
      ? INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.workerTierOnQuickstart
      : INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.workerTier;
  }

  /*
   * How late each of OneUptime's own checks is, from the time of its last
   * run (null: none recorded) and since when the answering server watches
   * - when it started: with no run recorded, a check is late once the
   * server has run for OWN_CHECKS_LATE_AFTER_MS without one.
   */
  public static getOwnChecks(data: {
    alertsLastRunAt: Date | null;
    capacityLastRunAt: Date | null;
    watchingSince: Date;
    now: Date;
  }): InstallationHealthOwnChecks {
    const lateSince: (lastRunAt: Date | null) => string | null = (
      lastRunAt: Date | null,
    ): string | null => {
      const since: Date = lastRunAt || data.watchingSince;

      if (Number.isNaN(since.getTime())) {
        return null;
      }

      return data.now.getTime() - since.getTime() > OWN_CHECKS_LATE_AFTER_MS
        ? since.toISOString()
        : null;
    };

    return {
      alertsLateSince: lateSince(data.alertsLastRunAt),
      capacityLateSince: lateSince(data.capacityLastRunAt),
    };
  }

  /*
   * Which of OneUptime's own checks are late, and since when: the earlier
   * of the late ones. Null when none is.
   */
  public static getOwnChecksLate(
    ownChecks: InstallationHealthOwnChecks | null | undefined,
  ): { since: string; isAlertsLate: boolean } | null {
    if (!ownChecks) {
      return null;
    }

    const isTime: (value: string | null) => value is string = (
      value: string | null,
    ): value is string => {
      return Boolean(value) && !Number.isNaN(Date.parse(value as string));
    };

    const late: Array<string> = [
      ownChecks.alertsLateSince,
      ownChecks.capacityLateSince,
    ].filter(isTime);

    if (late.length === 0) {
      return null;
    }

    return {
      since: late.reduce((earliest: string, time: string): string => {
        return Date.parse(time) < Date.parse(earliest) ? time : earliest;
      }),
      isAlertsLate: isTime(ownChecks.alertsLateSince),
    };
  }
}
