import {
  QUEUE_WAIT_DEFAULT_LIMIT,
  QUEUE_WAIT_FIX_AFTER_MS,
  QUEUE_WAIT_LIMITS,
  QueueWaitLimit,
} from "../InstanceHealth/HealthThresholds";
import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";
import { translationKey } from "../Translator";

/*
 * The limits are OneUptime Health's one rule for the background jobs
 * (HealthThresholds, #12768); every caller still finds them here.
 */
export type { QueueWaitLimit };
export { QUEUE_WAIT_DEFAULT_LIMIT, QUEUE_WAIT_FIX_AFTER_MS, QUEUE_WAIT_LIMITS };

/*
 * HOW LONG A QUEUE'S OLDEST JOB MAY WAIT, AND WHAT GIVES THE JOBS MORE
 * ROOM ON THIS INSTALL (#12931).
 *
 * Whether the workers keep up with a queue is how long its oldest waiting
 * job has waited (Server/Utils/InstanceHealth/InstanceCapacity's
 * readOldestWaitingMs), not how many jobs wait: a thousand telemetry
 * batches can be minutes of work, and two hundred subscriber fan-outs
 * that waited an hour are an hour late. Each queue has its own limit,
 * since on-call paging (WorkerCritical) and the probes' results
 * (MonitorIngest) cannot wait the ten minutes bulk telemetry can.
 *
 * OneUptime Health answers with these in both its places, which so agree
 * about every queue:
 *
 *   - its Capacity check, and the email it sends the master admins: near
 *     the limit once a queue's oldest job has waited `nearLimitMs`, and
 *     healthy again once it waits less than `healthyBelowMs`;
 *   - its QueueBacklog finding (npm run doctor, diagnose.sh, the Health
 *     page): every queue whose oldest job has waited `nearLimitMs`, worth a
 *     look, and something to fix once it has waited
 *     QUEUE_WAIT_FIX_AFTER_MS.
 *
 * And both name the same setting for more room (getQueueJobsSetting): who
 * runs the jobs on this install - the app, or workers apart from it - and
 * how it was installed decide it, so Docker Compose is never told a Helm
 * value, and the Helm chart's app pods are never told worker.replicaCount
 * while worker.enabled is false. A critical queue the install leaves to
 * critical workers of their own (WORKER_QUEUES=-critical, #12914) is
 * theirs: its setting is the critical workers'. The standalone quickstart
 * (compose.quickstart.yml, #13059) runs no workers apart from its app, so
 * it is never told a worker profile or config.env: its app works the
 * queues, or is given them back in its .env.
 *
 * Each queue is a QueueName value; a queue not named here has the default.
 * Capacity's email calls a queue critical from QUEUE_WAIT_FIX_AFTER_MS, the
 * line the finding is something to fix from (#12768).
 */

/*
 * A limit under a minute, as the Capacity page writes it: "30 seconds". A
 * plural, looked up as "{{count}} seconds" and "{{count}} seconds_one".
 */
export const QUEUE_WAIT_SECONDS: Readonly<{ one: string; other: string }> = {
  one: translationKey("{{count}} second"),
  other: translationKey("{{count}} seconds"),
};

export function getQueueWaitLimit(queue: string): QueueWaitLimit {
  return Object.prototype.hasOwnProperty.call(QUEUE_WAIT_LIMITS, queue)
    ? QUEUE_WAIT_LIMITS[queue]!
    : QUEUE_WAIT_DEFAULT_LIMIT;
}

/*
 * Whether a queue's oldest job has waited past its limit: from
 * `nearLimitMs` while it was not, and until it waits less than
 * `healthyBelowMs` once it was.
 */
export function isQueueWaitNearLimit(data: {
  queue: string;
  oldestWaitingMs: number;
  wasNearLimit?: boolean | undefined;
}): boolean {
  const limit: QueueWaitLimit = getQueueWaitLimit(data.queue);

  return data.wasNearLimit
    ? data.oldestWaitingMs >= limit.healthyBelowMs
    : data.oldestWaitingMs >= limit.nearLimitMs;
}

// How far a queue's oldest wait has gone toward its limit: 1 at the limit.
export function getQueueWaitShareOfLimit(data: {
  queue: string;
  oldestWaitingMs: number;
}): number {
  return data.oldestWaitingMs / getQueueWaitLimit(data.queue).nearLimitMs;
}

/*
 * Who runs the background jobs: the app, or workers apart from it -
 * Docker Compose's worker profile (docker-compose.scale.yml), the Helm
 * chart's worker tier (worker.enabled). A worker says so (APP_ROLE=worker),
 * or, started with every feature set (role "all"), takes no ingress
 * traffic (RECEIVES_INGRESS_TRAFFIC=false) as both installs set it for
 * workers; and an app that leaves the jobs to workers has
 * DISABLE_QUEUE_WORKERS set, as both installs set it with their workers on.
 * The jobs of a critical queue the install leaves to critical workers -
 * Docker Compose's critical-worker profile, the Helm chart's
 * criticalWorker tier - run on those (getQueueJobsRunByOf, #12914).
 */
export enum QueueJobsRunBy {
  App = "app",
  Workers = "workers",
  CriticalWorkers = "critical-workers",
}

export function readQueueJobsRunBy(
  env: Record<string, string | undefined>,
): QueueJobsRunBy {
  const role: string = (env["APP_ROLE"] || "").trim().toLowerCase();

  return role === "worker" ||
    env["RECEIVES_INGRESS_TRAFFIC"] === "false" ||
    env["DISABLE_QUEUE_WORKERS"] === "true"
    ? QueueJobsRunBy.Workers
    : QueueJobsRunBy.App;
}

export function readQueueJobsRunByValue(
  value: unknown,
): QueueJobsRunBy | undefined {
  return value === QueueJobsRunBy.App ||
    value === QueueJobsRunBy.Workers ||
    value === QueueJobsRunBy.CriticalWorkers
    ? value
    : undefined;
}

/*
 * Who runs one queue's jobs: the critical workers, for a critical queue
 * the install leaves to them (`criticalWorkerQueues`, read of
 * WORKER_QUEUES by Types/Queue/WorkerQueues' readCriticalWorkerQueues,
 * #12914); whoever runs the background jobs otherwise (`runBy`).
 */
export function getQueueJobsRunByOf(data: {
  queue: string | undefined;
  runBy?: QueueJobsRunBy | undefined;
  criticalWorkerQueues?: ReadonlyArray<string> | undefined;
}): QueueJobsRunBy | undefined {
  return data.queue && (data.criticalWorkerQueues || []).includes(data.queue)
    ? QueueJobsRunBy.CriticalWorkers
    : data.runBy;
}

// A setting's sentence, and the names it puts in its slots.
export interface QueueJobsSetting {
  template: string;
  slots: Record<string, string>;
}

/*
 * The standalone quickstart's (compose.quickstart.yml, #13059), by who runs
 * the jobs there. Its app works every queue unless its .env says otherwise,
 * and it runs no worker or critical worker containers: more room is the
 * server's, and jobs its .env left to workers are given back to the app.
 * OneUptime Health's fixes of the queues say the same on it
 * (QueueWorkersHealth), and the capacity email says these, so they are
 * written here, with the server's other sentences.
 */
export const QUEUE_JOBS_ON_QUICKSTART: Readonly<
  Record<QueueJobsRunBy, string>
> = {
  [QueueJobsRunBy.App]: translationKey(
    "The app works the queue itself: give the server more memory and CPU, and read the app's log for jobs that keep failing with docker compose -f compose.quickstart.yml logs app.",
  ),
  // DISABLE_QUEUE_WORKERS=true in its .env: no worker takes the jobs.
  [QueueJobsRunBy.Workers]: translationKey(
    "In .env beside compose.quickstart.yml, set DISABLE_QUEUE_WORKERS=false and leave WORKER_QUEUES out, so the app works every queue itself: the quickstart runs no worker containers. Then run docker compose -f compose.quickstart.yml up -d.",
  ),
  // WORKER_QUEUES=-critical in its .env: no critical worker takes them.
  [QueueJobsRunBy.CriticalWorkers]: translationKey(
    "WORKER_QUEUES in .env beside compose.quickstart.yml leaves the critical queues to critical workers of their own, which the quickstart does not run. Remove WORKER_QUEUES from .env so the app works them too, then run docker compose -f compose.quickstart.yml up -d.",
  ),
};

/*
 * What gives the background jobs more room, by how OneUptime was
 * installed and who runs them. Capacity's Workers setting
 * (INSTANCE_CAPACITY_SETTINGS) and the QueueBacklog finding's fix both
 * read these, so the Capacity page, its email, npm run doctor, diagnose.sh
 * and the Health page say the same.
 */
export const QUEUE_JOBS_SETTINGS: Readonly<
  Record<
    | ServerInstallKind.DockerCompose
    | ServerInstallKind.Kubernetes
    | ServerInstallKind.DockerComposeQuickstart,
    Readonly<Record<QueueJobsRunBy, QueueJobsSetting>>
  >
> = {
  [ServerInstallKind.DockerCompose]: {
    [QueueJobsRunBy.App]: {
      template: translationKey(
        "The app runs the background jobs: give it more memory and CPU, or start the worker profile of docker-compose.scale.yml to run them on workers of their own ({{composeFile}} and {{composeProfiles}} in config.env, with {{disableQueueWorkers}}).",
      ),
      slots: {
        composeFile: "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml",
        composeProfiles: "COMPOSE_PROFILES=worker",
        disableQueueWorkers: "DISABLE_QUEUE_WORKERS=true",
      },
    },
    [QueueJobsRunBy.Workers]: {
      template: translationKey(
        "Let more workers run: raise {{workerReplicas}} in config.env, or let each run more jobs at once with {{workerConcurrency}}, and give them the memory and CPU to match.",
      ),
      slots: {
        workerReplicas: "WORKER_REPLICAS",
        workerConcurrency: "WORKER_CONCURRENCY",
      },
    },
    // The critical-worker profile of docker-compose.scale.yml (#12914).
    [QueueJobsRunBy.CriticalWorkers]: {
      template: translationKey(
        "Let more critical workers run: raise {{criticalWorkerReplicas}} in config.env, and give them the memory and CPU to match.",
      ),
      slots: {
        criticalWorkerReplicas: "CRITICAL_WORKER_REPLICAS",
      },
    },
  },
  [ServerInstallKind.Kubernetes]: {
    [QueueJobsRunBy.App]: {
      template: translationKey(
        "The app pods run the background jobs while {{workerEnabled}} is false: raise {{appReplicaCount}} ({{appKedaMaxReplicas}} with KEDA), or turn the worker tier on.",
      ),
      slots: {
        workerEnabled: "worker.enabled",
        appReplicaCount: "app.replicaCount",
        appKedaMaxReplicas: "app.keda.maxReplicas",
      },
    },
    [QueueJobsRunBy.Workers]: {
      template: translationKey(
        "Let more workers run: raise {{kedaMaxReplicas}} with KEDA, or {{replicaCount}}.",
      ),
      slots: {
        kedaMaxReplicas: "worker.keda.maxReplicas",
        replicaCount: "worker.replicaCount",
      },
    },
    // The Helm chart's criticalWorker tier (#12914).
    [QueueJobsRunBy.CriticalWorkers]: {
      template: translationKey(
        "Let more critical workers run: raise {{kedaMaxReplicas}} with KEDA, or {{replicaCount}}.",
      ),
      slots: {
        kedaMaxReplicas: "criticalWorker.keda.maxReplicas",
        replicaCount: "criticalWorker.replicaCount",
      },
    },
  },
  // The standalone quickstart's own (#13059): nothing to fill in.
  [ServerInstallKind.DockerComposeQuickstart]: {
    [QueueJobsRunBy.App]: {
      template: QUEUE_JOBS_ON_QUICKSTART[QueueJobsRunBy.App],
      slots: {},
    },
    [QueueJobsRunBy.Workers]: {
      template: QUEUE_JOBS_ON_QUICKSTART[QueueJobsRunBy.Workers],
      slots: {},
    },
    [QueueJobsRunBy.CriticalWorkers]: {
      template: QUEUE_JOBS_ON_QUICKSTART[QueueJobsRunBy.CriticalWorkers],
      slots: {},
    },
  },
};

/*
 * This install's setting for more room, when OneUptime can tell how it was
 * installed and who runs the jobs; null otherwise.
 */
export function getQueueJobsSetting(data: {
  installKind?: ServerInstallKind | undefined;
  runBy?: QueueJobsRunBy | undefined;
}): QueueJobsSetting | null {
  if (
    !data.runBy ||
    (data.installKind !== ServerInstallKind.DockerCompose &&
      data.installKind !== ServerInstallKind.Kubernetes &&
      data.installKind !== ServerInstallKind.DockerComposeQuickstart)
  ) {
    return null;
  }

  return QUEUE_JOBS_SETTINGS[data.installKind][data.runBy];
}
