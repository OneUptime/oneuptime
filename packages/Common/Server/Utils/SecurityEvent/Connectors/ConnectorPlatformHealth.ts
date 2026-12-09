import { Queue as BullQueue } from "bullmq";
import OneUptimeDate from "../../../../Types/Date";
import {
  ConnectorPlatformStatus,
  ConnectorWorkerCountUnknownReason,
  SecurityConnectorCheck,
} from "../../../../Types/SecurityEvent/Connectors/ConnectorDiagnostics";
import { ClickhouseAppInstance } from "../../../Infrastructure/ClickhouseDatabase";
import Queue, { QueueName } from "../../../Infrastructure/Queue";
import { CLIENT_LIST_UNSUPPORTED_NAME } from "../../../Infrastructure/QueueHandover";
import QueueLiveness, {
  OVERDUE_SCHEDULED_JOB_AFTER_MS,
} from "../../../Infrastructure/QueueLiveness";
import logger from "../../Logger";
import { makeCheck } from "./Types";

/*
 * What the "Test connection" checklist can say about OneUptime itself.
 *
 * The connector complaint this exists for reads "connected, but nothing is
 * ingested", and half the time the source is fine: the poll never ran
 * because no process consumes the Worker queue (DISABLE_QUEUE_WORKERS=true
 * on the app with no worker deployment), or the Workers feature set never
 * registered the scheduler. Those facts live in Valkey, not in the
 * connection row, so a connection that was never polled looks exactly like
 * a healthy one that found nothing. These probes read them out.
 *
 * Every probe is best-effort and independent: an unreachable Valkey makes a
 * value null ("unknown"), never a thrown error and never a fake pass.
 */

/*
 * The job name the poll cron is registered under. Every Security Event
 * Connection provider, Google SecOps included, is enqueued by this one
 * cron. The retired "SecurityEvents:PollGoogleSecOpsConnections" is
 * deliberately NOT listed: its repeatable can outlive its code in Valkey
 * after an upgrade, and matching it would report the scheduler as
 * registered while the cron that actually enqueues polls is missing.
 *
 * These are the RAW names, colon included, because that is what BullMQ
 * reports. RunCron goes through Queue.addJob, which calls
 * queue.add(jobName, {}, { jobId, repeat: { pattern, jobId } }): BullMQ's
 * legacy repeatable API, not upsertJobScheduler. BullMQ 5.x
 * (Repeat.updateRepeatableJob, addRepeatableJob-2.lua) stores that
 * repeatable under an md5 of "name:jobId:endDate:tz:pattern" and writes
 * only `name` and `pattern` into its metadata hash, so getJobSchedulers()
 * lists it as { key: "<md5>", name: "SecurityEvents:Poll...", next,
 * pattern } with no `id`. Matching the sanitized "SecurityEvents-Poll..."
 * id against `id` therefore failed the scheduler check on every healthy
 * install (review finding scheduler-check-always-fails).
 */
export const CONNECTOR_SCHEDULER_JOB_NAMES: Array<string> = [
  "SecurityEvents:PollSecurityEventConnections",
];

// Two scheduler ticks of grace before a poll counts as overdue.
export const CONNECTOR_OVERDUE_GRACE_IN_MS: number = 2 * 60 * 1000;

export interface ConnectorScheduleFacts {
  isEnabled: boolean;
  pollIntervalInMinutes: number;
  createdAt?: Date | undefined;
  lastPolledAt?: Date | undefined;
  lastSuccessfulPollAt?: Date | undefined;
  lastEventIngestedAt?: Date | undefined;
  lastError?: string | undefined;
  // The oldest run still queued or running, when one exists.
  pendingRunCreatedAt?: Date | undefined;
}

/*
 * The fields of BullMQ's JobSchedulerJson this probe reads. Optional and
 * loosely typed on purpose: the value comes out of Valkey, and
 * getJobSchedulers() maps a repeat key whose metadata hash is gone to
 * undefined instead of dropping it, so an entry may be missing entirely.
 */
export interface ConnectorSchedulerEntry {
  key?: string | undefined;
  name?: string | undefined;
  next?: number | null | undefined;
}

/*
 * The optional accessors may be absent or present-but-undefined: the probes
 * only call what `typeof` reports as a function, and a queue missing one
 * leaves that value unknown.
 */
interface QueueLike {
  getWorkersCount?: (() => Promise<number>) | undefined;
  getWorkers?: (() => Promise<Array<unknown>>) | undefined;
  getJobSchedulers?:
    | ((
        start?: number,
        end?: number,
        asc?: boolean,
      ) => Promise<Array<ConnectorSchedulerEntry | null | undefined>>)
    | undefined;
  getWaitingCount: () => Promise<number>;
  getFailedCount: () => Promise<number>;
}

// The Worker queue's processes, or why they could not be counted.
interface WorkerCount {
  count: number | null;
  unknownReason: ConnectorWorkerCountUnknownReason | null;
}

export default class ConnectorPlatformHealth {
  public static async getPlatformStatus(data?: {
    queueOverride?: QueueLike | undefined;
    storageProbeOverride?: (() => Promise<boolean>) | undefined;
    // The Worker queue's overdue scheduled jobs, read instead of QueueLiveness.
    overdueProbeOverride?: (() => Promise<number | null>) | undefined;
  }): Promise<ConnectorPlatformStatus> {
    const status: ConnectorPlatformStatus = {
      workerConsumers: null,
      schedulerRegistered: null,
      queueWaiting: null,
      queueFailed: null,
      storageReachable: null,
    };

    let queue: QueueLike | null = null;

    try {
      queue =
        data?.queueOverride ||
        (Queue.getQueue(QueueName.Worker) as unknown as QueueLike);
    } catch (error) {
      logger.error(
        "ConnectorPlatformHealth: the Worker queue could not be opened.",
      );
      logger.error(error);
    }

    if (!queue) {
      status.workerConsumersUnknownReason =
        ConnectorWorkerCountUnknownReason.QueueUnreadable;
    }

    if (queue) {
      const workers: WorkerCount = await this.probeWorkerCount(queue);

      status.workerConsumers = workers.count;

      if (workers.unknownReason) {
        status.workerConsumersUnknownReason = workers.unknownReason;
      }

      /*
       * A Valkey that does not list its connections (#13043): whether a
       * process takes the Worker queue's jobs is read from its overdue
       * scheduled jobs instead, which need no CLIENT LIST.
       */
      if (
        workers.unknownReason ===
        ConnectorWorkerCountUnknownReason.ClientListRefused
      ) {
        status.workerQueueOverdueJobs = await this.probeOverdueJobs(
          data?.overdueProbeOverride,
        );
      }

      try {
        if (typeof queue.getJobSchedulers === "function") {
          const schedulers: Array<ConnectorSchedulerEntry | null | undefined> =
            await queue.getJobSchedulers(0, 1000, true);
          const matches: Array<ConnectorSchedulerEntry> = [];

          for (const scheduler of schedulers) {
            if (scheduler && this.isConnectorScheduler(scheduler)) {
              matches.push(scheduler);
            }
          }

          status.schedulerRegistered = matches.length > 0;
          const nextRuns: Array<number> = matches
            .map((scheduler: ConnectorSchedulerEntry): number => {
              return typeof scheduler.next === "number" &&
                Number.isFinite(scheduler.next)
                ? scheduler.next
                : 0;
            })
            .filter((value: number): boolean => {
              return value > 0;
            });
          if (nextRuns.length > 0) {
            status.schedulerNextRunAt = new Date(
              Math.min(...nextRuns),
            ).toISOString();
          }
        }
      } catch (error) {
        logger.error("ConnectorPlatformHealth: scheduler probe failed.");
        logger.error(error);
      }

      try {
        status.queueWaiting = await queue.getWaitingCount();
      } catch (error) {
        logger.error("ConnectorPlatformHealth: waiting count probe failed.");
        logger.error(error);
      }

      try {
        status.queueFailed = await queue.getFailedCount();
      } catch (error) {
        logger.error("ConnectorPlatformHealth: failed count probe failed.");
        logger.error(error);
      }
    }

    try {
      status.storageReachable = data?.storageProbeOverride
        ? await data.storageProbeOverride()
        : await ClickhouseAppInstance.checkConnnectionStatus();
    } catch (error) {
      logger.error("ConnectorPlatformHealth: storage probe failed.");
      logger.error(error);
      status.storageReachable = false;
    }

    return status;
  }

  /*
   * Whether one getJobSchedulers() entry is a connector poll cron. `name`
   * is the match for every registration BullMQ can describe (see
   * CONNECTOR_SCHEDULER_JOB_NAMES). The key prefix covers the one shape
   * where the name cannot be read back: a repeatable still kept under a
   * pre-md5 concatenated key ("name:jobId:endDate:tz:pattern") whose
   * metadata hash is gone. BullMQ then rebuilds the entry by splitting the
   * key on ":", which cuts "SecurityEvents:Poll..." in half and reports the
   * name as "SecurityEvents", but the key still starts with the full name.
   */
  public static isConnectorScheduler(
    scheduler: ConnectorSchedulerEntry,
  ): boolean {
    const name: string =
      typeof scheduler.name === "string" ? scheduler.name : "";
    const key: string = typeof scheduler.key === "string" ? scheduler.key : "";

    return CONNECTOR_SCHEDULER_JOB_NAMES.some((jobName: string): boolean => {
      return name === jobName || key.startsWith(`${jobName}:`);
    });
  }

  /*
   * getWorkers first: BullMQ's getWorkersCount is its length, and where
   * Valkey does not know CLIENT (some managed ones), getWorkers answers one
   * made-up client named "GCP does not support client list", which
   * getWorkersCount counts as a worker. Unknown then, never one: as
   * QueueLiveness and QueueHandover read it (#12927). And said why: Valkey
   * answered, and only cannot list who is connected (#13043).
   */
  private static async probeWorkerCount(
    queue: QueueLike,
  ): Promise<WorkerCount> {
    try {
      if (typeof queue.getWorkers === "function") {
        const workers: Array<unknown> = await queue.getWorkers();

        if (
          workers.some((worker: unknown): boolean => {
            return (
              typeof worker === "object" &&
              worker !== null &&
              (worker as { name?: unknown }).name ===
                CLIENT_LIST_UNSUPPORTED_NAME
            );
          })
        ) {
          return {
            count: null,
            unknownReason: ConnectorWorkerCountUnknownReason.ClientListRefused,
          };
        }

        return { count: workers.length, unknownReason: null };
      }

      if (typeof queue.getWorkersCount === "function") {
        return { count: await queue.getWorkersCount(), unknownReason: null };
      }
    } catch (error) {
      logger.error("ConnectorPlatformHealth: worker count probe failed.");
      logger.error(error);
    }

    return {
      count: null,
      unknownReason: ConnectorWorkerCountUnknownReason.QueueUnreadable,
    };
  }

  // The Worker queue's overdue scheduled jobs; null when they could not be read.
  private static async probeOverdueJobs(
    override: (() => Promise<number | null>) | undefined,
  ): Promise<number | null> {
    try {
      if (override) {
        return await override();
      }

      const [answer] = await QueueLiveness.read({
        queueNames: [QueueName.Worker],
      });

      return answer?.overdue ?? null;
    } catch (error) {
      logger.error("ConnectorPlatformHealth: overdue jobs probe failed.");
      logger.error(error);
      return null;
    }
  }

  /*
   * The Background workers check when the processes could not be counted
   * (#13043). Where Valkey does not list its connections, it answered:
   * reachability is not what is wrong, and nothing about Valkey changes
   * it. The Worker queue's overdue scheduled jobs say instead whether a
   * process takes its jobs: one overdue fails, and none passes once the
   * poll scheduler is registered, so there is a job that would be late.
   * Where the queue could not be read, Valkey's reachability is the fix.
   */
  private static toUncountedWorkersCheck(
    status: ConnectorPlatformStatus,
    startedAtMs: number,
  ): SecurityConnectorCheck {
    if (
      status.workerConsumersUnknownReason !==
      ConnectorWorkerCountUnknownReason.ClientListRefused
    ) {
      return makeCheck({
        key: "worker-consumers",
        name: "Background workers",
        status: "warn",
        startedAtMs,
        message:
          "Could not determine how many processes consume the Worker queue: the queue could not be read.",
        remediation:
          "Check that Valkey is reachable from the API and worker processes.",
      });
    }

    const overdue: number | null | undefined = status.workerQueueOverdueJobs;
    const overdueAfterMinutes: number = Math.round(
      OVERDUE_SCHEDULED_JOB_AFTER_MS / 60000,
    );

    if (typeof overdue === "number" && overdue > 0) {
      return makeCheck({
        key: "worker-consumers",
        name: "Background workers",
        status: "fail",
        startedAtMs,
        message: `${overdue} scheduled job${overdue === 1 ? " of the Worker queue is" : "s of the Worker queue are"} more than ${overdueAfterMinutes} minutes overdue, so no process takes its jobs on time, and scheduled polls, on-demand runs and imports wait. This Valkey does not list its connections, so the processes cannot be counted.`,
        remediation:
          "Set DISABLE_QUEUE_WORKERS=false on the app (the config.example.env default) or run the dedicated worker deployment (Helm: worker.enabled: true). If a worker runs, read its logs for jobs that do not finish.",
        details: { workerQueueOverdueJobs: overdue },
      });
    }

    if (overdue === 0 && status.schedulerRegistered === true) {
      return makeCheck({
        key: "worker-consumers",
        name: "Background workers",
        status: "pass",
        startedAtMs,
        message: `No scheduled job of the Worker queue is more than ${overdueAfterMinutes} minutes overdue, so a process takes its jobs. This Valkey does not list its connections, so the processes cannot be counted.`,
        details: {
          workerQueueOverdueJobs: 0,
          ...(status.queueWaiting !== null
            ? { queueWaiting: status.queueWaiting }
            : {}),
          ...(status.queueFailed !== null
            ? { queueFailed: status.queueFailed }
            : {}),
        },
      });
    }

    return makeCheck({
      key: "worker-consumers",
      name: "Background workers",
      status: "warn",
      startedAtMs,
      message:
        "This Valkey does not list its connections (CLIENT LIST), as some managed Valkey and Redis services do not, so the processes consuming the Worker queue cannot be counted.",
      remediation:
        "Valkey is reachable, and nothing about it needs to change. A saved connection's Scheduled polling check, and the worker logs, show whether a worker takes the jobs.",
    });
  }

  /*
   * Deployment-level checks. The same three for every connection.
   */
  public static toPlatformChecks(
    status: ConnectorPlatformStatus,
  ): Array<SecurityConnectorCheck> {
    const startedAtMs: number = Date.now();
    const checks: Array<SecurityConnectorCheck> = [];

    if (status.workerConsumers === null) {
      checks.push(this.toUncountedWorkersCheck(status, startedAtMs));
    } else if (status.workerConsumers === 0) {
      checks.push(
        makeCheck({
          key: "worker-consumers",
          name: "Background workers",
          status: "fail",
          startedAtMs,
          message:
            "No process is consuming the Worker queue, so scheduled polls, on-demand runs and imports never execute.",
          remediation:
            "Set DISABLE_QUEUE_WORKERS=false on the app (the config.example.env default) or run the dedicated worker deployment (Helm: worker.enabled: true). A connection test from this page does not need a worker, which is why it can report this while polling stays silent.",
          details: { workerConsumers: 0 },
        }),
      );
    } else {
      checks.push(
        makeCheck({
          key: "worker-consumers",
          name: "Background workers",
          status: "pass",
          startedAtMs,
          message: `${status.workerConsumers} process${status.workerConsumers === 1 ? "" : "es"} consuming the Worker queue.`,
          details: {
            workerConsumers: status.workerConsumers,
            ...(status.queueWaiting !== null
              ? { queueWaiting: status.queueWaiting }
              : {}),
            ...(status.queueFailed !== null
              ? { queueFailed: status.queueFailed }
              : {}),
          },
        }),
      );
    }

    if (status.schedulerRegistered === null) {
      checks.push(
        makeCheck({
          key: "scheduler",
          name: "Poll scheduler",
          status: "warn",
          startedAtMs,
          message: "Could not read the scheduler registration from the queue.",
          remediation:
            "Check that Valkey is reachable and that the Workers feature set started without errors.",
        }),
      );
    } else if (!status.schedulerRegistered) {
      checks.push(
        makeCheck({
          key: "scheduler",
          name: "Poll scheduler",
          status: "fail",
          startedAtMs,
          message:
            "The minute-cadence poll scheduler is not registered, so no connection is ever enqueued for polling.",
          remediation:
            "The Workers feature set registers the scheduler when a process boots. Restart the app or worker and check its startup logs for Workers errors.",
        }),
      );
    } else {
      checks.push(
        makeCheck({
          key: "scheduler",
          name: "Poll scheduler",
          status: "pass",
          startedAtMs,
          message: status.schedulerNextRunAt
            ? `Registered; next tick at ${status.schedulerNextRunAt}.`
            : "Registered.",
          ...(status.schedulerNextRunAt
            ? { details: { nextRunAt: status.schedulerNextRunAt } }
            : {}),
        }),
      );
    }

    if (status.storageReachable === null) {
      checks.push(
        makeCheck({
          key: "storage",
          name: "Security event storage",
          status: "warn",
          startedAtMs,
          message: "Could not probe the analytics database.",
        }),
      );
    } else if (!status.storageReachable) {
      checks.push(
        makeCheck({
          key: "storage",
          name: "Security event storage",
          status: "fail",
          startedAtMs,
          message:
            "The analytics database that stores security events did not answer, so imported records cannot be written.",
          remediation:
            "Check ClickHouse health and the CLICKHOUSE_* connection settings on the API and worker processes.",
        }),
      );
    } else {
      checks.push(
        makeCheck({
          key: "storage",
          name: "Security event storage",
          status: "pass",
          startedAtMs,
          message: "The analytics database answered.",
        }),
      );
    }

    return checks;
  }

  /*
   * For a product that sends its alerts (CrowdSec, #11158), in place of the
   * schedule: when the last of them arrived, read off the connection's row.
   * None yet is a warning, with how to send one, never a failure: a quiet
   * week has no alert to send.
   */
  public static toAlertsReceivedCheck(data: {
    lastEventIngestedAt: Date | undefined | null;
    // How to send one, in the product's own words.
    howToSendOne: string;
  }): SecurityConnectorCheck {
    const startedAtMs: number = Date.now();

    if (!data.lastEventIngestedAt) {
      return makeCheck({
        key: "alerts-received",
        name: "Alerts received",
        status: "warn",
        startedAtMs,
        message: "No alert has arrived through this connection yet.",
        remediation: data.howToSendOne,
      });
    }

    return makeCheck({
      key: "alerts-received",
      name: "Alerts received",
      status: "pass",
      startedAtMs,
      message: `The last alert arrived at ${new Date(data.lastEventIngestedAt).toISOString()}.`,
      details: {
        lastEventIngestedAt: new Date(data.lastEventIngestedAt).toISOString(),
      },
    });
  }

  /*
   * The connection's own schedule, read off its row. Only meaningful for a
   * saved connection; the unsaved-settings test skips it.
   */
  public static toScheduleCheck(
    facts: ConnectorScheduleFacts,
    now: Date = OneUptimeDate.getCurrentDate(),
  ): SecurityConnectorCheck {
    const startedAtMs: number = Date.now();
    const intervalMs: number =
      Math.max(1, facts.pollIntervalInMinutes || 5) * 60 * 1000;

    if (!facts.isEnabled) {
      return makeCheck({
        key: "connection-schedule",
        name: "Scheduled polling",
        status: "warn",
        startedAtMs,
        message:
          "Scheduled polling is disabled for this connection, so nothing is imported automatically.",
        remediation:
          "Enable the connection to poll on its interval. On-demand runs and imports still work while it is disabled.",
      });
    }

    if (
      facts.pendingRunCreatedAt &&
      now.getTime() - facts.pendingRunCreatedAt.getTime() >
        CONNECTOR_OVERDUE_GRACE_IN_MS
    ) {
      return makeCheck({
        key: "connection-schedule",
        name: "Scheduled polling",
        status: "fail",
        startedAtMs,
        message: `A run has been queued since ${facts.pendingRunCreatedAt.toISOString()} and no worker has picked it up. New polls are blocked until it finishes or expires (20 minutes).`,
        remediation:
          "Fix the background workers (see the Background workers check). The stale run expires on its own and polling resumes.",
      });
    }

    if (!facts.lastPolledAt) {
      const ageMs: number = facts.createdAt
        ? now.getTime() - facts.createdAt.getTime()
        : 0;

      if (ageMs > CONNECTOR_OVERDUE_GRACE_IN_MS) {
        return makeCheck({
          key: "connection-schedule",
          name: "Scheduled polling",
          status: "fail",
          startedAtMs,
          message: `This connection was created ${Math.round(ageMs / 60000)} minutes ago and has never been polled.`,
          remediation:
            "Polling is driven by the background workers and the poll scheduler; see those checks. If both pass, use Run now to trigger a poll and read its run history.",
        });
      }

      return makeCheck({
        key: "connection-schedule",
        name: "Scheduled polling",
        status: "pass",
        startedAtMs,
        message:
          "Not polled yet; the first scheduled poll runs within the next scheduler tick.",
      });
    }

    const dueAtMs: number = facts.lastPolledAt.getTime() + intervalMs;

    if (now.getTime() > dueAtMs + CONNECTOR_OVERDUE_GRACE_IN_MS) {
      return makeCheck({
        key: "connection-schedule",
        name: "Scheduled polling",
        status: "fail",
        startedAtMs,
        message: `The last poll attempt was at ${facts.lastPolledAt.toISOString()}, which is later than the ${facts.pollIntervalInMinutes} minute interval allows.`,
        remediation:
          "Polls are overdue. Check the Background workers and Poll scheduler checks, then the worker logs.",
        details: {
          lastPolledAt: facts.lastPolledAt.toISOString(),
          intervalMinutes: facts.pollIntervalInMinutes,
        },
      });
    }

    if (facts.lastError) {
      return makeCheck({
        key: "connection-schedule",
        name: "Scheduled polling",
        status: "fail",
        startedAtMs,
        message: `The last poll attempt failed: ${facts.lastError}`,
        remediation:
          "Read the error prefix to see which step failed. The checks above exercise the same steps live.",
        details: {
          lastPolledAt: facts.lastPolledAt.toISOString(),
          ...(facts.lastSuccessfulPollAt
            ? { lastSuccessfulPollAt: facts.lastSuccessfulPollAt.toISOString() }
            : {}),
        },
      });
    }

    return makeCheck({
      key: "connection-schedule",
      name: "Scheduled polling",
      status: "pass",
      startedAtMs,
      message: facts.lastEventIngestedAt
        ? `Polling on schedule; last poll ${facts.lastPolledAt.toISOString()}, last event imported ${facts.lastEventIngestedAt.toISOString()}.`
        : `Polling on schedule; last poll ${facts.lastPolledAt.toISOString()}. No event has been imported yet, which is expected while the source creates none.`,
      details: {
        lastPolledAt: facts.lastPolledAt.toISOString(),
        ...(facts.lastSuccessfulPollAt
          ? { lastSuccessfulPollAt: facts.lastSuccessfulPollAt.toISOString() }
          : {}),
        ...(facts.lastEventIngestedAt
          ? { lastEventIngestedAt: facts.lastEventIngestedAt.toISOString() }
          : {}),
      },
    });
  }

  /*
   * Exported for tests that hand-build a queue: the real BullMQ class is
   * only referenced for its type.
   */
  public static isQueueLike(value: unknown): value is BullQueue {
    return Boolean(value) && typeof value === "object";
  }
}
