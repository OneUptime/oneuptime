import JobDictionary from "./JobDictionary";
import CronLock, { CronLockTake, CronLockTakeResult } from "./CronLock";
import CronRunReport from "./CronRunReport";
import Queue, { QueueJob, QueueName } from "Common/Server/Infrastructure/Queue";
import WorkerQueues from "Common/Server/Infrastructure/WorkerQueues";
import {
  AppVersion,
  DisableQueueWorkers,
  IsDevelopment,
} from "Common/Server/EnvironmentConfig";
import { parseBooleanEnvVar } from "Common/Server/Utils/EnvParse";
import CronTab from "Common/Server/Utils/CronTab";
import JobDeadline, {
  JOB_DEADLINE_GRACE_MS,
} from "Common/Server/Utils/JobDeadline";
import QueueJobContext from "Common/Server/Utils/QueueJobContext";
import ScheduledJobRuns from "Common/Server/Utils/InstanceHealth/ScheduledJobRuns";
import { ScheduledJobOutcome } from "Common/Types/InstallationHealth/ScheduledJobsHealth";
import TimeoutException from "Common/Types/Exception/TimeoutException";
import logger from "Common/Server/Utils/Logger";
import Telemetry, {
  Span,
  SpanException,
  SpanStatusCode,
} from "Common/Server/Utils/Telemetry";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";

/*
 * Life-critical crons (on-call paging, escalations, heartbeats, active monitor
 * online/offline sweeps, SLA checks) run on the dedicated WorkerCritical queue
 * so slow batch crons or large subscriber fan-outs can never head-of-line
 * block paging (#11749).
 */
export const CRITICAL_CRON_JOB_NAMES: ReadonlySet<string> = new Set<string>([
  "OnCallDutyPolicyExecutionLog:ExecutePendingExecutions",
  "OnCallDutyPolicyExecutionLog:PageAgainAfterAcknowledgementTimeout",
  "OnCallDutyPolicyExecutionLog:TimeoutStuckExecutions",
  "OnCallDutyPolicyExecutionLog:ReviewAiFirstResponderHolds",
  "UserOnCallLog:ExecutePendingExecutions",
  "UserOnCallLog:TimeoutStuckExecutions",
  "UserOnCallLogTimeline:SettleStuckNotifications",
  "IncomingRequestMonitor:CheckHeartbeat",
  "IncomingEmailMonitor:CheckOnlineStatus",
  "ServerMonitor:CheckOnlineStatus",
  "Probe:UpdateConnectionStatus",
  "ProbeStatusMonitor:CheckProbeStatus",
  "NetworkDeviceMonitor:CheckStalePolls",
  "AlertIncidentRule:DeclareIncidentsWhenWaitIsUp",
  "IncidentSla:CheckSlaBreaches",
  "ScheduledMaintenance:ChangeStateToOngoing",
  "ScheduledMaintenance:ChangeStateToEnded",
  "TelemetryMonitor:MonitorTelemetryMonitor",
  /*
   * The capacity check that tells the master admins the background jobs
   * are falling behind (#12931): on the Worker queue, its own warning
   * waited in the backlog it was about.
   */
  "InstanceHealth:EvaluateInstanceCapacity",
]);

/*
 * Bulk subscriber fan-out, report, and digest crons run on the dedicated
 * WorkerNotifications queue so a 100k-subscriber burst never starves general
 * crons or on-call paging (#11749).
 */
export const NOTIFICATION_CRON_JOB_NAMES: ReadonlySet<string> = new Set<string>(
  [
    "Announcement:SendNotificationToSubscribers",
    "Announcement:SendUpdateNotificationToSubscribers",
    "ScheduledMaintenance:SendNotificationToSubscribers",
    "ScheduledMaintenance:SendSubscriberRemindersOnEventScheduled",
    "ScheduledMaintenancePublicNote:SendNotificationToSubscribers",
    "ScheduledMaintenancePublicNote:SendUpdateNotificationToSubscribers",
    "ScheduledMaintenanceStateTimeline:SendNotificationToSubscribers",
    "StatusPage:SendReportToSubscribers",
    "Incident:SendNotificationToSubscribers",
    "Incident:SendPostmortemNotificationToSubscribers",
    "IncidentPublicNote:SendNotificationToSubscribers",
    "IncidentPublicNote:SendUpdateNotificationToSubscribers",
    "IncidentStateTimeline:SendNotificationToSubscribers",
    "IncidentEpisode:SendNotificationToSubscribers",
    "IncidentEpisodePublicNote:SendNotificationToSubscribers",
    "IncidentEpisodePublicNote:SendUpdateNotificationToSubscribers",
    "IncidentEpisodeStateTimeline:SendNotificationToSubscribers",
    "EmailRollup:FlushDueRollups",
    "WorkspaceNotificationSummary:SendSummary",
  ],
);

/*
 * Deterministic 32-bit FNV-1a hash of a cron job name so every worker pod
 * computes the exact same staggered schedule (preserving BullMQ repeatable
 * idempotency across pods without coordination).
 */
export function hashCronJobName(jobName: string): number {
  let hash: number = 0x811c9dc5;

  for (let i: number = 0; i < jobName.length; i++) {
    hash ^= jobName.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193);
  }

  return hash >>> 0;
}

const WHOLE_NUMBER_REGEX: RegExp = /^\d+$/;

/*
 * Spreads non-critical 5-field `:00` cron schedules across seconds (and across
 * the minute step for step-minute, hourly, and daily schedules) so 191+ crons
 * do not fire in lockstep on every 5th minute and stampede Postgres/Valkey
 * (#11749).
 *
 * Explicit minute lists (e.g. "2,7,12,...,57") are used instead of "2/5" so
 * every cron-parser version interprets the staggered pattern identically.
 *
 * Minute 0 leaves the minute to this (EVERY_HOUR is "0 * * * *", #12150); a
 * schedule at any other minute names that minute on purpose ("15 * * * *":
 * after a job at :01) and keeps it. Tests/Workers/CronStaggerGuard.test.ts
 * checks that every job's schedule is moved, but those listed with why.
 */
export function staggerCronSchedule(jobName: string, schedule: string): string {
  const trimmed: string = schedule.trim();
  const fields: Array<string> = trimmed.split(/\s+/);

  // Only stagger standard 5-field cron expressions; leave 6-field ones intact.
  if (fields.length !== 5) {
    return trimmed;
  }

  const [minute, hour, dayOfMonth, month, dayOfWeek] = fields as [
    string,
    string,
    string,
    string,
    string,
  ];
  const hash: number = hashCronJobName(jobName);
  // 1..59 so staggered crons never land on the :00 second burst.
  const secondOffset: number = 1 + (hash % 59);

  // Every minute: "* * * * *" or "*/1 * * * *"
  if (
    (minute === "*" || minute === "*/1") &&
    hour === "*" &&
    dayOfMonth === "*" &&
    month === "*" &&
    dayOfWeek === "*"
  ) {
    return `${secondOffset} * * * * *`;
  }

  // Every N minutes (where N divides 60, e.g. */2, */5, */10, */15, */30)
  const stepMatch: RegExpMatchArray | null = minute.match(/^\*\/(\d+)$/);

  if (
    stepMatch &&
    hour === "*" &&
    dayOfMonth === "*" &&
    month === "*" &&
    dayOfWeek === "*"
  ) {
    const step: number = parseInt(stepMatch[1]!, 10);

    if (step >= 2 && step <= 30 && 60 % step === 0) {
      const minuteOffset: number = (hash >>> 8) % step;
      const minutes: Array<number> = [];

      for (let m: number = minuteOffset; m < 60; m += step) {
        minutes.push(m);
      }

      return `${secondOffset} ${minutes.join(",")} * * * *`;
    }
  }

  // Top-of-hour: "0 * * * *" or "0 */N * * *"
  if (
    minute === "0" &&
    dayOfMonth === "*" &&
    month === "*" &&
    dayOfWeek === "*"
  ) {
    const minuteOffset: number = (hash >>> 8) % 60;
    return `${secondOffset} ${minuteOffset} ${hour} * * *`;
  }

  // Daily/weekly at midnight: "0 0 * * *" or "0 0 * * 0"
  if (minute === "0" && WHOLE_NUMBER_REGEX.test(hour)) {
    const minuteOffset: number = (hash >>> 8) % 60;
    return `${secondOffset} ${minuteOffset} ${hour} ${dayOfMonth} ${month} ${dayOfWeek}`;
  }

  return trimmed;
}

export function isCronStaggeringEnabled(): boolean {
  /*
   * Enabled by default in all non-test runtimes. In Jest (NODE_ENV === "test"),
   * existing job-registration unit tests assert raw CronTime expressions on a
   * mocked Queue.addJob; staggering tests opt in via WORKER_CRON_STAGGER_ENABLED=true
   * or exercise staggerCronSchedule() directly. WORKER_CRON_STAGGER_ENABLED
   * set to true or false, in any case, decides either way (#12876).
   */
  return parseBooleanEnvVar(
    "WORKER_CRON_STAGGER_ENABLED",
    process.env["NODE_ENV"] !== "test",
  );
}

export function resolveCronQueueName(
  jobName: string,
  explicitQueueName?: QueueName | undefined,
): QueueName {
  if (explicitQueueName) {
    return explicitQueueName;
  }

  if (CRITICAL_CRON_JOB_NAMES.has(jobName) && QueueName.WorkerCritical) {
    return QueueName.WorkerCritical;
  }

  if (
    NOTIFICATION_CRON_JOB_NAMES.has(jobName) &&
    QueueName.WorkerNotifications
  ) {
    return QueueName.WorkerNotifications;
  }

  return QueueName.Worker;
}

/*
 * A job's run at startup (runOnStartup) is queued once per rollout, not once
 * per process that starts (#12151). The first process of a release to start
 * queues it. The others queue nothing until the job's window has passed:
 * the rest of the rollout, a scale-out, and a process that crashes and
 * starts again. So a rollout of 20 pods runs Monitor:KeepCurrentStateConsistent
 * once, not 20 times. A new release has windows of its own, so its first
 * process runs each job at once, as an upgrade needs.
 *
 * The window is the job's period: the longest gap between two of its runs.
 * Within it, the job's schedule runs the job anyway. It is at least
 * STARTUP_RUN_MIN_WINDOW_MS, which covers a rollout of a job that runs every
 * few minutes, and at most STARTUP_RUN_MAX_WINDOW_MS.
 *
 * In development every start still queues the run. There is one process,
 * restarted on every change, and a developer may restart it to try a job.
 */
export const STARTUP_RUN_MIN_WINDOW_MS: number = 15 * 60 * 1000;

export const STARTUP_RUN_MAX_WINDOW_MS: number = 24 * 60 * 60 * 1000;

export function startupRunWindowInMs(schedule: string): number {
  const periodInSeconds: number | null = CronTab.getIntervalInSeconds(schedule);

  if (!periodInSeconds) {
    return STARTUP_RUN_MIN_WINDOW_MS;
  }

  return Math.min(
    STARTUP_RUN_MAX_WINDOW_MS,
    Math.max(STARTUP_RUN_MIN_WINDOW_MS, periodInSeconds * 1000),
  );
}

// Queue.addJob's options for a job's run at startup.
export function startupRunOptions(
  jobName: string,
  schedule: string,
): { onceWithin?: { key: string; ms: number } | undefined } {
  if (IsDevelopment) {
    return {};
  }

  return {
    onceWithin: {
      key: `startup:${jobName}:${AppVersion}`,
      ms: startupRunWindowInMs(schedule),
    },
  };
}

/*
 * What a scheduled job runs, handed its deadline: when its time limit runs
 * out, or it lost its lock (JobDeadline, CronLock). A job that loops checks
 * deadline.hasPassed() between pages and items and stops there. RunCron
 * always hands it one; optional so a job can still be run, and typed, as a
 * function of no arguments - give it a default (JobDeadline.none()).
 *
 * And its report (CronRunReport, #12930): a run that goes on past a failure
 * tells it, and ends as failed once it returns. A run that throws ends as
 * failed too. One that catches its error and only logs it would end as
 * completed, and look fine everywhere but its log line: a guard test refuses
 * such a job (NoSwallowedCronErrorsGuard.test.ts).
 */
export type CronRunFunction = (
  deadline?: JobDeadline,
  report?: CronRunReport,
) => Promise<void>;

/*
 * A job that runs jobs only when they have work, at their schedule, in place
 * of a schedule of each job's own (CronOptions.dispatchedBy, #12153): each
 * time, it looks for the work of every job it runs at once, and queues only
 * the jobs that have some (Utils/OwnerNotificationJobs).
 */
export interface CronDispatcher {
  // The dispatcher's own job, the one with the schedule.
  readonly jobName: string;
  // Takes on a job, as RunCron registers it.
  add: (job: {
    jobName: string;
    queueName: QueueName;
    schedule: string;
  }) => void;
}

export interface CronOptions {
  /*
   * When the job runs. A job with a dispatcher (dispatchedBy) runs at most
   * this often, and only when its dispatcher finds it has work.
   */
  schedule: string;
  runOnStartup: boolean;
  timeoutInMS?: number | undefined;
  queueName?: QueueName | undefined;
  /*
   * Let a run start while another run of the job is still going. Every
   * scheduled job runs one at a time by default (CronLock); set this only
   * for a job whose runs must overlap, and say why where it is set.
   */
  allowOverlap?: boolean | undefined;
  /*
   * The dispatcher that runs this job when it has work (CronDispatcher).
   * The job then has no schedule of its own in Redis, and no run at
   * startup. Each run is the same as a scheduled run: it takes the job's
   * lock (CronLock) and has the job's time limit. The schedule an earlier
   * release registered for the job is retired once no running server
   * claims it (runWorkerJob).
   */
  dispatchedBy?: CronDispatcher | undefined;
}

type RunCronFunction = (
  jobName: string,
  options: CronOptions,
  runFunction: CronRunFunction,
) => void;

/*
 * How a run ended, for its record (#12929): skipped while its previous run
 * was still going; timed out when it threw for its time limit, or was still
 * going past its time limit and grace - its queue job failed then
 * (QueueWorker.runJobWithTimeout); failed when it threw; else succeeded. A
 * run that stopped at its deadline and returned in time succeeded: a
 * backlog worked through over several runs is not a failure (#11017).
 */
export function getScheduledJobOutcome(data: {
  outcome: "success" | "error" | "skipped";
  error: unknown;
  deadline: JobDeadline;
  finishedAt: Date;
}): ScheduledJobOutcome {
  if (data.outcome === "skipped") {
    return ScheduledJobOutcome.Skipped;
  }

  const threwForItsTimeLimit: boolean =
    data.deadline.hasPassed() &&
    (data.error instanceof TimeoutException ||
      (data.error as { name?: string } | undefined)?.name ===
        "TimeoutException");

  const endsAt: Date | null = data.deadline.endsAt;

  const ranPastItsTimeLimit: boolean =
    endsAt !== null &&
    data.finishedAt.getTime() > endsAt.getTime() + JOB_DEADLINE_GRACE_MS;

  if (threwForItsTimeLimit || ranPastItsTimeLimit) {
    return ScheduledJobOutcome.TimedOut;
  }

  return data.outcome === "error"
    ? ScheduledJobOutcome.Failed
    : ScheduledJobOutcome.Success;
}

/*
 * The function the Worker queue runs for a scheduled job: one run at a time
 * (CronLock), each handed its deadline and its report. A run that reported a
 * failure ends as failed, after its lock is released. Each run, and each
 * run skipped, leaves its record (ScheduledJobRuns, #12929).
 */
export function buildCronJobFunction(data: {
  jobName: string;
  options: Pick<CronOptions, "allowOverlap">;
  runFunction: CronRunFunction;
}): (job?: QueueJob, deadline?: JobDeadline) => Promise<void> {
  return async (_job?: QueueJob, deadline?: JobDeadline): Promise<void> => {
    /*
     * The run's own deadline: it passes with the queue job's time limit, and
     * also when the run loses its lock.
     */
    const timeoutInMs: number = JobDictionary.getTimeoutInMs(data.jobName);

    const runDeadline: JobDeadline = new JobDeadline({
      parent: deadline,
      endsAt: deadline ? undefined : new Date(Date.now() + timeoutInMs),
    });

    /*
     * Run outside the queue (no queue deadline), the job still runs out of
     * time at its time limit, so its lock can never outlast it.
     */
    let ownTimeLimit: ReturnType<typeof setTimeout> | null = null;

    if (!deadline) {
      ownTimeLimit = setTimeout(() => {
        runDeadline.end(
          new TimeoutException(
            `${data.jobName} ran out of its time limit and stopped. Its next run carries on with what is left.`,
          ),
        );
      }, timeoutInMs);
      ownTimeLimit.unref?.();
    }

    const startNs: bigint = process.hrtime.bigint();
    const startedAt: Date = new Date();
    let outcome: "success" | "error" | "skipped" = "success";
    let failure: unknown = undefined;
    const report: CronRunReport = new CronRunReport();

    /*
     * The record of the run OneUptime Health reads (ScheduledJobRuns,
     * #12929), with or without an OpenTelemetry exporter. The run never
     * waits for it, and it never throws.
     */
    const recordRun: () => void = (): void => {
      const finishedAt: Date = new Date();

      const recorded: ScheduledJobOutcome = getScheduledJobOutcome({
        outcome,
        error: failure,
        deadline: runDeadline,
        finishedAt,
      });

      ScheduledJobRuns.record({
        jobName: data.jobName,
        outcome: recorded,
        startedAt,
        finishedAt,
        error:
          recorded === ScheduledJobOutcome.TimedOut && failure === undefined
            ? new TimeoutException(
                `${data.jobName} was still running past its time limit.`,
              )
            : failure,
      }).catch(() => {
        // A record never fails a run (ScheduledJobRuns.record never throws).
      });
    };

    /*
     * Ends the run as failed when it reported a failure: thrown once the run
     * function has returned and its lock is released, so the queue job
     * fails and the run counter records outcome=error.
     */
    const throwWhatTheRunReported: () => void = (): void => {
      const failure: Error | null = report.getFailure();

      if (failure) {
        throw failure;
      }
    };

    const recordCronMetrics: () => void = (): void => {
      try {
        if (
          typeof Telemetry.isMetricsEnabled !== "function" ||
          !Telemetry.isMetricsEnabled()
        ) {
          return;
        }
        const attrs: Record<string, string> = {
          "cron.job": data.jobName,
          "cron.runner": "bullmq",
          outcome,
        };
        if (typeof AppMetrics.getCronRunCounter === "function") {
          AppMetrics.getCronRunCounter().add(1, attrs);
        }
        if (
          outcome !== "skipped" &&
          typeof AppMetrics.getCronRunDuration === "function"
        ) {
          const durationMs: number =
            Number(process.hrtime.bigint() - startNs) / 1e6;
          AppMetrics.getCronRunDuration().record(durationMs, attrs);
        }
      } catch {
        // Metrics must never break cron execution.
      }
    };

    try {
      if (data.options.allowOverlap) {
        QueueJobContext.setPhase("Running cron handler", { log: false });
        await data.runFunction(runDeadline, report);
        throwWhatTheRunReported();
        return;
      }

      QueueJobContext.setPhase("Acquiring cron lock", { log: false });

      const lock: CronLockTake = await CronLock.take({
        jobName: data.jobName,
        deadline: runDeadline,
      });

      if (lock.result === CronLockTakeResult.HeldByAnotherRun) {
        outcome = "skipped";
        QueueJobContext.log("Skipped: previous run still holds the cron lock.");
        try {
          if (
            typeof Telemetry.isMetricsEnabled === "function" &&
            Telemetry.isMetricsEnabled() &&
            typeof AppMetrics.getCronSkippedCounter === "function"
          ) {
            AppMetrics.getCronSkippedCounter().add(1, {
              "cron.job": data.jobName,
              reason: "held_by_another_run",
            });
          }
        } catch {
          // Metrics must never break cron execution.
        }
        logger.debug(
          `${data.jobName}: skipping this run, the previous run is still going.`,
          { service: "workers" },
        );
        return;
      }

      try {
        QueueJobContext.setPhase("Running cron handler", { log: false });
        await data.runFunction(runDeadline, report);
      } finally {
        await lock.release();
      }

      throwWhatTheRunReported();
    } catch (err) {
      outcome = "error";
      failure = err;
      throw err;
    } finally {
      recordCronMetrics();
      recordRun();
      if (ownTimeLimit) {
        clearTimeout(ownTimeLimit);
      }
    }
  };
}

/*
 * Hands a job to its dispatcher (CronOptions.dispatchedBy): true once the
 * dispatcher has taken it on, and the job is not to be scheduled. A job its
 * dispatcher could not take on is scheduled as any other job instead: a job
 * nothing runs would tell nobody anything.
 */
function dispatch(jobName: string, options: CronOptions): boolean {
  const dispatcher: CronDispatcher | undefined = options.dispatchedBy;

  if (!dispatcher) {
    return false;
  }

  try {
    dispatcher.add({
      jobName: jobName,
      queueName: resolveCronQueueName(jobName, options.queueName),
      schedule: options.schedule,
    });
  } catch (err) {
    logger.error(
      `${jobName}: ${dispatcher.jobName} could not take it on, so it runs on a schedule of its own.`,
      { service: "workers" },
    );
    logger.error(err, { service: "workers" });
    return false;
  }

  JobDictionary.setDispatched(jobName);

  logger.debug(
    `${jobName}: no schedule of its own; ${dispatcher.jobName} runs it when it has work.`,
    { service: "workers" },
  );

  return true;
}

const RunCron: RunCronFunction = (
  jobName: string,
  options: CronOptions,
  runFunction: CronRunFunction,
): void => {
  // Start a telemetry span for the RunCron operation
  return Telemetry.startActiveSpan<void>({
    name: "RunCron",
    options: {
      attributes: {
        jobName: jobName,
        "options.schedule": options.schedule,
        "options.runOnStartup": options.runOnStartup,
      },
    },
    fn: (span: Span): void => {
      try {
        // Set the timeout if provided
        if (options.timeoutInMS) {
          JobDictionary.setTimeoutInMs(jobName, options.timeoutInMS);
        }

        // Set the job function in JobDictionary
        JobDictionary.setJobFunction(
          jobName,
          buildCronJobFunction({
            jobName: jobName,
            options: options,
            runFunction: runFunction,
          }),
        );

        const isDispatched: boolean = Boolean(
          options.dispatchedBy && dispatch(jobName, options),
        );

        const queueName: QueueName = resolveCronQueueName(
          jobName,
          options.queueName,
        );

        /*
         * Listed by OneUptime Health's Scheduled Jobs, with the record of
         * its runs (#12929): in every process that registers it, the API
         * servers' too, so the server that answers can list it.
         */
        JobDictionary.setScheduled({
          jobName: jobName,
          schedule: options.schedule,
          queueName: queueName,
          isCritical:
            queueName === QueueName.WorkerCritical ||
            CRITICAL_CRON_JOB_NAMES.has(jobName),
          dispatchedBy:
            isDispatched && options.dispatchedBy
              ? options.dispatchedBy.jobName
              : null,
        });

        // Run by its dispatcher when it has work, with no schedule of its own.
        if (isDispatched) {
          return;
        }

        /*
         * API / ingest pods with DISABLE_QUEUE_WORKERS=true never consume
         * queues; skipping cron registration avoids redundant Valkey writes
         * and schedule-claim churn from stateless pods on every deploy/scale
         * event (#11749). JobDictionary is still populated above.
         */
        if (DisableQueueWorkers) {
          logger.debug(
            "DISABLE_QUEUE_WORKERS=true: skipping cron registration for " +
              jobName,
            { service: "workers" },
          );
          return;
        }

        /*
         * A queue this process leaves to others (WORKER_QUEUES, #12914):
         * the processes that take its jobs register its schedules, claim
         * them, and queue the runs at startup. JobDictionary is still
         * populated above, and so is the Scheduled Jobs list (#12929).
         */
        if (!WorkerQueues.isWorkedHere(queueName)) {
          logger.debug(
            `WORKER_QUEUES leaves out the ${queueName} queue: skipping cron registration for ${jobName}`,
            { service: "workers" },
          );
          return;
        }

        logger.debug("Adding job to the queue: " + jobName, {
          service: "workers",
        });

        const isCriticalJob: boolean =
          queueName === QueueName.WorkerCritical ||
          CRITICAL_CRON_JOB_NAMES.has(jobName);
        const scheduleAt: string =
          !isCriticalJob && isCronStaggeringEnabled()
            ? staggerCronSchedule(jobName, options.schedule)
            : options.schedule;

        /*
         * When a cron moved from QueueName.Worker to an isolated queue
         * (WorkerCritical or WorkerNotifications), retire any leftover
         * repeatable definition on QueueName.Worker so it never fires twice
         * after an upgrade (#11749).
         */
        if (
          queueName !== QueueName.Worker &&
          typeof Queue.removeRepeatableByName === "function"
        ) {
          Queue.removeRepeatableByName(QueueName.Worker, jobName).catch(
            (err: Error) => {
              return logger.error(err, { service: "workers" });
            },
          );
        }

        // Add the job to the queue with the specified schedule
        Queue.addJob(
          queueName,
          jobName,
          jobName,
          {},
          {
            scheduleAt,
          },
        ).catch((err: Error) => {
          return logger.error(err, { service: "workers" });
        });

        /*
         * Run the job now if specified: once per rollout, by the first
         * process of the release to start (startupRunOptions).
         */
        if (options.runOnStartup) {
          Queue.addJob(
            queueName,
            jobName,
            jobName,
            {},
            startupRunOptions(jobName, options.schedule),
          ).catch((err: Error) => {
            return logger.error(err, { service: "workers" });
          });
        }
      } catch (err) {
        // log this error
        logger.error(err, { service: "workers" });

        // record exception
        span.recordException(err as SpanException);

        // set span status
        span.setStatus({
          code: SpanStatusCode.ERROR,
        });
      } finally {
        span.end();
      }
    },
  });
};

export default RunCron;
