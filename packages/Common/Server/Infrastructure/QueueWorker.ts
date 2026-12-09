import { QueueJob, QueueName } from "./Queue";
import QueueJobConnections from "./Postgres/QueueJobConnections";
import QueueJobsRunning, { RunningQueueJob } from "./QueueJobsRunning";
import TimeoutException from "../../Types/Exception/TimeoutException";
import JobDeadline, { JOB_DEADLINE_GRACE_MS } from "../Utils/JobDeadline";
import QueueJobContext, {
  QueueJobContextSnapshot,
} from "../Utils/QueueJobContext";
import { Worker } from "bullmq";
import { Link, ROOT_CONTEXT, context } from "@opentelemetry/api";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import QueueJobTraceContext from "../Utils/Telemetry/QueueJobTraceContext";
import AppMetrics from "../Utils/Telemetry/AppMetrics";
import TelemetryContext from "../Utils/Telemetry/TelemetryContext";
import {
  COMPONENT_ATTRIBUTE_KEY,
  TelemetryComponent,
  UNIT_OF_WORK_ATTRIBUTE_KEY,
  UnitOfWork,
} from "../../Types/Telemetry/UnitOfWork";
import Telemetry, { Span, SpanKind, SpanStatusCode } from "../Utils/Telemetry";
import Redis from "./Redis";
import { getQueueWorkerName } from "./QueueLiveness";
import WorkerQueues from "./WorkerQueues";
import QueueJobFailures from "../Utils/InstanceHealth/QueueJobFailures";
import { AppVersion } from "../EnvironmentConfig";
import GracefulShutdown, { ShutdownPriority } from "../Utils/GracefulShutdown";
import logger from "../Utils/Logger";
import ProcessLiveness from "../Utils/ProcessLiveness";

/*
 * A QUEUE WORKER TAKES NO JOB UNTIL ITS PROCESS HAS STARTED.
 *
 * A worker built by getWorker() does not take jobs from its queue when it is
 * built. It waits for startProcessingJobs(), which the process calls once it
 * is connected to every datastore its jobs use and has started
 * (App/Index.ts, where it opens the StartupGate). A worker built after that
 * starts at once.
 *
 * Some workers are built when their module is imported - the telemetry
 * worker (ProcessTelemetry) - and their process then takes a while before it
 * can run a job: it waits for the migrate Job to apply the schema migrations
 * its code needs (up to DATABASE_MIGRATION_WAIT_TIMEOUT_MS), and only then
 * connects to Valkey and ClickHouse. A worker that took jobs meanwhile
 * failed every one of them ("Database not connected", "Redis not
 * connected") at its full concurrency, as fast as it could take them, and
 * after three attempts each was dropped. In one rollout a migration that
 * could not finish held the new worker pods at that wait for hours, and
 * they threw away the probes' results - and the logs, metrics and traces -
 * that the older pods, still running, would have recorded.
 */
interface WorkerWaitingToStart {
  queueName: QueueName;
  worker: Worker;
  // Jobs it runs at once.
  concurrency: number;
}

const UUID_JOB_NAME_PATTERN: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const UUID_RESUME_JOB_NAME_PATTERN: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}-resume$/i;

export default class QueueWorker {
  private static jobsMayBeProcessed: boolean = false;
  private static workersWaitingToStart: Array<WorkerWaitingToStart> = [];
  // Jobs the started workers of this process run at once, by queue.
  private static jobsAtOnceByQueue: Map<QueueName, number> = new Map<
    QueueName,
    number
  >();

  /*
   * Keep metric attribute cardinality strictly bounded even when a queue uses
   * an entity UUID as its BullMQ job name (for example Workflow schedules and
   * WorkflowLog runs/resumes).
   */
  public static getMetricJobName(
    queueName: QueueName,
    rawJobName: string | undefined,
  ): string {
    const name: string = rawJobName || "unknown";

    if (UUID_RESUME_JOB_NAME_PATTERN.test(name)) {
      return queueName === QueueName.Workflow ? "ResumeWorkflow" : "dynamic";
    }

    if (UUID_JOB_NAME_PATTERN.test(name)) {
      return queueName === QueueName.Workflow ? "ExecuteWorkflow" : "dynamic";
    }

    return name;
  }

  /*
   * From now on the queue workers take jobs: those built so far start, and
   * every one built later starts as it is built. Called once the process is
   * connected to its datastores and started; calling it again does nothing.
   */
  public static startProcessingJobs(): void {
    if (QueueWorker.jobsMayBeProcessed) {
      return;
    }

    QueueWorker.jobsMayBeProcessed = true;

    const waiting: Array<WorkerWaitingToStart> =
      QueueWorker.workersWaitingToStart;

    QueueWorker.workersWaitingToStart = [];

    for (const entry of waiting) {
      QueueWorker.runWorker(entry.worker, entry.queueName);
    }

    QueueWorker.sayWorkersStarted(waiting);
  }

  /*
   * Says which workers now take jobs, how many each runs at once, and how
   * many the process runs at once in all, beside the Postgres pool's line
   * (PostgresDatabase): the jobs of every queue share the queue jobs'
   * Postgres connections (#12158).
   */
  private static sayWorkersStarted(
    started: Array<{ queueName: QueueName; concurrency: number }>,
  ): void {
    if (started.length === 0) {
      return;
    }

    for (const entry of started) {
      QueueWorker.jobsAtOnceByQueue.set(
        entry.queueName,
        (QueueWorker.jobsAtOnceByQueue.get(entry.queueName) || 0) +
          entry.concurrency,
      );
    }

    let jobsAtOnce: number = 0;

    for (const count of QueueWorker.jobsAtOnceByQueue.values()) {
      jobsAtOnce += count;
    }

    logger.info(
      `Queue workers now take jobs: ${started
        .map((entry: { queueName: QueueName; concurrency: number }) => {
          return `${entry.queueName} (${entry.concurrency} at once)`;
        })
        .join(
          ", ",
        )}. This process runs up to ${jobsAtOnce} jobs at once in all.`,
    );
  }

  // Whether startProcessingJobs() has been called.
  public static isProcessingJobs(): boolean {
    return QueueWorker.jobsMayBeProcessed;
  }

  /*
   * The queues of the workers still waiting for startProcessingJobs(), in
   * the order they were built.
   */
  public static getQueuesWaitingToStart(): Array<QueueName> {
    return QueueWorker.workersWaitingToStart.map(
      (entry: WorkerWaitingToStart) => {
        return entry.queueName;
      },
    );
  }

  /*
   * The queues this process built a worker for, started or still waiting
   * to start (#12927): OneUptime Health tells a server that works the
   * queues itself from one that leaves them to worker containers or pods.
   */
  public static getQueuesWorkedHere(): Array<QueueName> {
    return Array.from(
      new Set<QueueName>([
        ...QueueWorker.jobsAtOnceByQueue.keys(),
        ...QueueWorker.getQueuesWaitingToStart(),
      ]),
    );
  }

  /*
   * Starts a worker's fetch loop, as BullMQ's own autorun would - outside
   * every span (see getWorker), and with a failure to run reported as the
   * worker's "error" event. A loop that ends while nothing closes the worker
   * takes the queue's jobs no more: /status/live fails from then on, so
   * Kubernetes restarts the container (ProcessLiveness, #12922).
   */
  private static runWorker(worker: Worker, queueName: QueueName): void {
    context.with(ROOT_CONTEXT, () => {
      worker.run().then(
        () => {
          QueueWorker.onLoopEnded(worker, queueName, null);
        },
        (error: Error) => {
          worker.emit("error", error);
          QueueWorker.onLoopEnded(worker, queueName, error);
        },
      );
    });
  }

  private static onLoopEnded(
    worker: Worker,
    queueName: QueueName,
    error: Error | null,
  ): void {
    try {
      if (worker.closing || GracefulShutdown.isInProgress()) {
        return;
      }

      const message: string = (error?.message || "").trim().replace(/\.+$/, "");
      const why: string = message ? `: ${message}` : "";

      ProcessLiveness.queueLoopStopped(
        worker,
        `the queue worker for ${queueName} stopped taking jobs${why}`,
      );
      logger.error(
        `Queue worker for ${queueName} stopped taking jobs${why}. Its jobs wait until this process restarts: /status/live fails from now on, so Kubernetes restarts it.`,
      );
    } catch {
      // Nothing waits for the loop's promise: this must not reject it.
    }
  }

  /*
   * Default BullMQ lock duration per queue when a caller does not specify one.
   * BullMQ's own default (30s) is far shorter than our 2-10 minute worker,
   * workflow, runbook, and AI investigation timeouts, causing spurious stall
   * redeliveries whenever a GC pause or heavy batch briefly delays renewal
   * (#11749).
   */
  public static getDefaultLockDurationMs(queueName: QueueName): number {
    switch (queueName) {
      case QueueName.Worker:
      case QueueName.WorkerNotifications:
        return 5 * 60 * 1000;
      case QueueName.WorkerCritical:
      case QueueName.Runbook:
        return 2 * 60 * 1000;
      case QueueName.Workflow:
        return 3 * 60 * 1000;
      case QueueName.AIInvestigation:
        return 10 * 60 * 1000;
      default:
        return 60 * 1000;
    }
  }

  @CaptureSpan()
  public static getWorker(
    queueName: QueueName,
    /*
     * `token` is the lock this worker holds on the job, which moving the job
     * back to its queue needs (UnknownQueueJob.handBack).
     */
    onJobInQueue: (job: QueueJob, token?: string) => Promise<void>,
    options: {
      concurrency: number;
      /**
       * How long (in ms) the worker will hold a lock on the job before it's considered stalled
       * if the event loop is blocked and the lock cannot be extended in time.
       * Defaults to BullMQ default (30s) if not provided.
       */
      lockDuration?: number;
      /**
       * Maximum number of times a job can be re-processed due to stall detection
       * before being moved to failed. Defaults to BullMQ default (1) if not provided.
       */
      maxStalledCount?: number;
      /**
       * How often (in ms) BullMQ runs moveStalledJobsToWait. Defaults to 120s
       * for long-lock queues (>= 120s) and 60s otherwise to cut Valkey Lua load.
       */
      stalledInterval?: number;
      /**
       * Blocking wait timeout (in seconds) when the queue is drained.
       */
      drainDelay?: number;
    },
  ): Worker | null {
    /*
     * A queue this process leaves to others (WORKER_QUEUES, #12914): no
     * worker, so BullMQ counts none of this process's among the queue's
     * workers, and none of its jobs runs here.
     */
    if (!WorkerQueues.isWorkedHere(queueName)) {
      logger.debug(
        `WORKER_QUEUES leaves out the ${queueName} queue: this process takes none of its jobs.`,
      );
      return null;
    }

    const instrumentedJobHandler: (
      job: QueueJob,
      token?: string,
    ) => Promise<void> = async (
      job: QueueJob,
      token?: string,
    ): Promise<void> => {
      const startNs: bigint = process.hrtime.bigint();
      const startedAtMs: number = Date.now();
      const metricJobName: string = QueueWorker.getMetricJobName(
        queueName,
        job.name,
      );
      const baseAttributes: Record<string, string> = {
        "messaging.system": "bullmq",
        "messaging.destination.name": queueName,
        "messaging.operation.name": metricJobName,
      };

      AppMetrics.getWorkerJobsInFlight().add(1, baseAttributes);

      // Named by the shutdown if it stops waiting for this job (#12921).
      const running: RunningQueueJob = QueueJobsRunning.started({
        queueName,
        jobName: job.name,
        jobId: job.id,
      });

      try {
        if (
          typeof job.timestamp === "number" &&
          job.timestamp > 0 &&
          typeof AppMetrics.getWorkerJobWaitDuration === "function"
        ) {
          const delayMs: number =
            typeof (job as { delay?: unknown }).delay === "number"
              ? (job as { delay?: number }).delay ?? 0
              : 0;
          const waitMs: number = Math.max(
            0,
            Date.now() - (job.timestamp + delayMs),
          );
          AppMetrics.getWorkerJobWaitDuration().record(waitMs, baseAttributes);
        }

        if (
          typeof job.attemptsMade === "number" &&
          job.attemptsMade > 0 &&
          typeof AppMetrics.getWorkerJobRetryCounter === "function"
        ) {
          AppMetrics.getWorkerJobRetryCounter().add(1, baseAttributes);
        }
      } catch {
        // Queue wait/retry metrics must never disrupt job execution.
      }

      /*
       * The span that enqueued the job, taken out of its data before the
       * handler sees it. The job's root span links to it (see
       * QueueJobTraceContext for why a link, not a parent).
       */
      const enqueuedBy: Link | null = QueueJobTraceContext.takeFromJobData(
        job.data,
      );

      let outcome: "success" | "failure" | "timeout" | "delayed" = "success";

      try {
        /*
         * Seed a telemetry-context scope for this job so every span and log it
         * produces inherits the queue/job name plus any tenant identifiers
         * carried in the job payload (projectId, monitorId, incidentId, ...).
         */
        await QueueJobContext.runWithJob(
          {
            queueName,
            job,
            startedAtMs,
          },
          () => {
            return TelemetryContext.runWithContext(
              {
                queueName: queueName,
                jobName: job.name || "unknown",
                /*
                 * Set EXPLICITLY, never inherited. A job enqueued from inside an
                 * HTTP request would otherwise inherit that request's
                 * "http-request" marker, and ErrorClassResolver would then trust a
                 * user-error classification for work that has no client behind it.
                 */
                [UNIT_OF_WORK_ATTRIBUTE_KEY]: UnitOfWork.WorkerJob,
                [COMPONENT_ATTRIBUTE_KEY]: TelemetryComponent.Worker,
                ...TelemetryContext.pickKnownAttributes(job.data),
              },
              () => {
                /*
                 * Wrap the job in an explicit root span so every background job has
                 * a consistent, named trace root that carries the seeded context —
                 * the @CaptureSpan service calls it makes become children of this.
                 *
                 * `root: true` makes it a new trace whatever context the job
                 * handler happens to run in. Without it the job joined the trace
                 * of whatever span was active when the worker was built (see
                 * below): every job the worker ran, for the life of the process,
                 * became one endless trace.
                 */
                return Telemetry.startActiveSpan<Promise<void>>({
                  name: `worker.job ${queueName}/${job.name || "unknown"}`,
                  options: {
                    root: true,
                    kind: SpanKind.CONSUMER,
                    attributes: {
                      "messaging.system": "bullmq",
                      "messaging.destination.name": queueName,
                      "messaging.operation.name": job.name || "unknown",
                      ...(job.id !== undefined
                        ? { "messaging.message.id": String(job.id) }
                        : {}),
                      ...(typeof job.attemptsMade === "number"
                        ? { "messaging.bullmq.attempts_made": job.attemptsMade }
                        : {}),
                    },
                    ...(enqueuedBy ? { links: [enqueuedBy] } : {}),
                  },
                  fn: async (span: Span): Promise<void> => {
                    try {
                      /*
                       * As a job of this queue: the Postgres connections it
                       * borrows count against the queue jobs' share of the
                       * pool, so requests always have the rest
                       * (Postgres/QueueJobConnections).
                       */
                      await QueueJobConnections.runAsQueueJob(
                        queueName,
                        (): Promise<void> => {
                          return onJobInQueue(job, token);
                        },
                      );
                      span.setStatus({ code: SpanStatusCode.OK });
                    } catch (err) {
                      if (QueueWorker.isMovedBackToQueue(err)) {
                        // Not a failure: the job waits in its queue again.
                        span.setStatus({ code: SpanStatusCode.OK });
                        throw err;
                      }

                      if (
                        !(err instanceof TimeoutException) &&
                        (err as { name?: string })?.name !== "TimeoutException"
                      ) {
                        const errorText: string =
                          err instanceof Error ? err.message : String(err);
                        QueueJobContext.log(`Failed with error: ${errorText}`);
                      }

                      /*
                       * Route through the normalizer rather than calling
                       * span.recordException directly. Two reasons, both real:
                       *
                       * 1. The SDK reads `exception.code` before `exception.name`,
                       *    and every OneUptime ExceptionCode IS an HTTP status, so
                       *    the raw call typed every failed job's event "400" /
                       *    "422" — collapsing unrelated failures into a handful of
                       *    meaningless Issue groups.
                       * 2. This is the one exception-producing site the ingest
                       *    drop filter cannot reach, because the raw call set no
                       *    span attributes for a filter to match on.
                       *
                       * Because worker jobs run under unit_of_work="worker-job", a
                       * user-error class escaping a job is promoted back to
                       * code-fault — worker BUGS get louder while tenant-config
                       * noise gets quieter, which is the correct direction.
                       */
                      Telemetry.recordExceptionOnSpan({
                        span,
                        exception: err,
                      });
                      throw err;
                    } finally {
                      Telemetry.endSpan(span);
                    }
                  },
                });
              },
            );
          },
        );
      } catch (err) {
        if (QueueWorker.isMovedBackToQueue(err)) {
          /*
           * Rethrown as it is: BullMQ leaves a job that throws DelayedError
           * where the handler moved it, and neither fails nor completes it.
           */
          outcome = "delayed";
          throw err;
        }

        outcome =
          err instanceof TimeoutException ||
          (err as { name?: string })?.name === "TimeoutException"
            ? "timeout"
            : "failure";
        throw QueueWorker.toReportableError(
          err,
          `${queueName}/${job.name || "unknown"} (job ${job.id ?? "unknown"})`,
        );
      } finally {
        QueueJobsRunning.finished(running);

        const elapsedNs: bigint = process.hrtime.bigint() - startNs;
        const durationMs: number = Number(elapsedNs) / 1e6;
        const attributes: Record<string, string> = {
          ...baseAttributes,
          outcome,
        };

        AppMetrics.getWorkerJobCounter().add(1, attributes);
        AppMetrics.getWorkerJobDuration().record(durationMs, attributes);
        AppMetrics.getWorkerJobsInFlight().add(-1, baseAttributes);
      }
    };

    /*
     * Built, and run (runWorker), outside every span. The fetch loop BullMQ
     * starts - every job handler call, every "failed" listener and the log
     * lines they write - runs in the context it was started in for the life
     * of the process. That context held this method's own span (and a
     * caller's, when one starts a worker), so every job used to join the
     * trace of a span that ended at startup.
     */
    const connection: ReturnType<typeof Redis.getBullMQConnection> =
      typeof Redis.getBullMQConnection === "function"
        ? Redis.getBullMQConnection()
        : Redis.getRedisOptions();
    const lockDuration: number =
      options.lockDuration ?? QueueWorker.getDefaultLockDurationMs(queueName);
    const stalledInterval: number =
      options.stalledInterval ?? (lockDuration >= 120_000 ? 120_000 : 60_000);

    /*
     * Named by its release: BullMQ names the worker's connection
     * bull:<queue>:w:<name>, so OneUptime Health can say which releases
     * work each queue (QueueLiveness, #12927).
     */
    const workerName: string | undefined = getQueueWorkerName(AppVersion);

    const worker: Worker = context.with(ROOT_CONTEXT, () => {
      return new Worker(queueName, instrumentedJobHandler, {
        connection,
        concurrency: options.concurrency,
        ...(workerName ? { name: workerName } : {}),
        // Started by runWorker, never by the constructor (see the top).
        autorun: false,
        stalledInterval,
        lockDuration,
        ...(options.maxStalledCount !== undefined
          ? { maxStalledCount: options.maxStalledCount }
          : {}),
        ...(options.drainDelay !== undefined
          ? { drainDelay: options.drainDelay }
          : {}),
      });
    });

    /*
     * Always log job failures to the container log, independent of telemetry
     * configuration. Error visibility used to ride on @CaptureSpan's
     * exception path, but the decorator is a passthrough when no span
     * exporter is installed — without this listener a job that throws on
     * such a deployment lands in the Redis failed set with no log line.
     */
    worker.on("failed", (job: QueueJob | undefined, error: Error) => {
      logger.error(
        `Queue job failed: ${queueName}/${job?.name || "unknown"} (job ${
          job?.id ?? "unknown"
        })`,
      );
      logger.error(error);

      /*
       * Counted by its name once BullMQ gives up on it - a job that removes
       * itself when done too, which leaves no failed job - so OneUptime
       * Health can say which jobs keep failing (#12932). Not waited for.
       */
      if (job && QueueJobFailures.isFinalFailure(job)) {
        QueueJobFailures.record({
          queueName: queueName,
          jobName: job.name,
          error: error,
          at:
            typeof job.finishedOn === "number"
              ? new Date(job.finishedOn)
              : new Date(),
        }).catch(() => {
          // record() never throws: a count that cannot be written is dropped.
        });
      }
    });

    worker.on("stalled", (jobId: string, prev: string) => {
      logger.warn(
        `Queue job stalled: ${queueName} (job ${jobId}, previous state: ${prev})`,
      );
      try {
        if (typeof AppMetrics.getWorkerJobStalledCounter === "function") {
          AppMetrics.getWorkerJobStalledCounter().add(1, {
            "messaging.system": "bullmq",
            "messaging.destination.name": queueName,
          });
        }
      } catch {
        // Metrics must never break BullMQ event listeners.
      }
    });

    worker.on("error", (error: Error) => {
      logger.error(`Queue worker error on ${queueName}:`);
      logger.error(error);
      try {
        if (typeof AppMetrics.getWorkerErrorCounter === "function") {
          AppMetrics.getWorkerErrorCounter().add(1, {
            "messaging.system": "bullmq",
            "messaging.destination.name": queueName,
          });
        }
      } catch {
        // Metrics must never break BullMQ event listeners.
      }
    });

    /*
     * Stop pulling new jobs and let in-flight ones finish on shutdown. Runs in
     * the Workers tier — before datastores are drained — so jobs mid-flight can
     * still reach Postgres / Redis. Replaces a SIGINT-only handler that never
     * fired in containers (Kubernetes / docker stop send SIGTERM). The tier
     * may use all the time the platform gives but the later tiers' reserve;
     * the jobs still running when it stops waiting are named (#12921).
     */
    GracefulShutdown.registerHandler(
      `QueueWorker:${queueName}`,
      ShutdownPriority.Workers,
      () => {
        return worker.close();
      },
      {
        describeUnfinished: (): Array<string> => {
          return QueueJobsRunning.describe(queueName);
        },
      },
    );

    if (QueueWorker.jobsMayBeProcessed) {
      QueueWorker.runWorker(worker, queueName);
      QueueWorker.sayWorkersStarted([
        { queueName: queueName, concurrency: options.concurrency },
      ]);
    } else {
      QueueWorker.workersWaitingToStart.push({
        queueName: queueName,
        worker: worker,
        concurrency: options.concurrency,
      });
    }

    return worker;
  }

  /*
   * Whether a job handler moved its job back to the queue (job.moveToDelayed)
   * and threw BullMQ's DelayedError to say so, as UnknownQueueJob.handBack
   * does. Matched by name, as BullMQ itself also matches it.
   */
  public static isMovedBackToQueue(err: unknown): boolean {
    return (err as { name?: unknown })?.name === "DelayedError";
  }

  private static toReportableError(err: unknown, context: string): unknown {
    const messageIsUseful: (value: unknown) => boolean = (
      value: unknown,
    ): boolean => {
      const message: unknown = (value as { message?: unknown })?.message;
      if (typeof message !== "string") {
        return false;
      }

      const normalized: string = message.trim().toLowerCase();
      return (
        normalized.length > 0 &&
        normalized !== "null" &&
        normalized !== "undefined"
      );
    };

    if (err instanceof Error && messageIsUseful(err)) {
      return err;
    }

    const detailParts: Array<string> = [];

    const name: unknown = (err as { name?: unknown })?.name;
    if (typeof name === "string" && name && name !== "Error") {
      detailParts.push(name);
    }

    const rawMessage: unknown = (err as { message?: unknown })?.message;
    if (typeof rawMessage === "string" && rawMessage.trim()) {
      detailParts.push(rawMessage.trim());
    }

    if (detailParts.length === 0) {
      let serialized: string;
      try {
        serialized =
          typeof err === "object" && err !== null
            ? JSON.stringify(err)
            : String(err);
      } catch {
        serialized = Object.prototype.toString.call(err);
      }

      detailParts.push(
        serialized && serialized !== "{}" ? serialized : String(err),
      );
    }

    const reportable: Error = new Error(
      `${context} failed with a non-descriptive error (original message was empty/null). Detail: ${detailParts.join(
        ": ",
      )}`,
    );

    const originalStack: unknown = (err as { stack?: unknown })?.stack;
    if (typeof originalStack === "string" && originalStack) {
      reportable.stack = originalStack;
    }

    return reportable;
  }

  /*
   * Runs a job with a time limit. The job is handed its deadline
   * (JobDeadline), which passes when the limit runs out, so its own loops
   * stop at their next check instead of going on beside the job's next run.
   *
   * A job that stops there and returns within JOB_DEADLINE_GRACE_MS of its
   * limit is recorded as it settled: a backlog worked through over several
   * runs - each run stopping at its deadline, the next carrying on - is not
   * a failure. A job still going at the end of the grace is failed with a
   * TimeoutException ("Job Timeout") - the reason its deadline passed with,
   * unless something ended the deadline earlier (CronLock, its lock lost).
   * Nothing cuts off work already in flight - a job that never checks its
   * deadline runs on as before, only failed.
   */
  @CaptureSpan()
  public static async runJobWithTimeout(
    timeoutInMS: number,
    jobCallback: (deadline: JobDeadline) => Promise<void>,
  ): Promise<void> {
    // The deadline's timer, then the grace's: one at a time.
    let timer: ReturnType<typeof setTimeout> | undefined;

    const limitInMS: number = Math.max(0, timeoutInMS);

    const deadline: JobDeadline = new JobDeadline({
      endsAt: new Date(Date.now() + limitInMS),
    });

    const hasJobContext: boolean = QueueJobContext.isActive();

    if (hasJobContext) {
      QueueJobContext.setTimeoutContext({
        timeoutMs: limitInMS,
        deadline,
      });

      const snapshot: QueueJobContextSnapshot | null =
        QueueJobContext.getCurrent();
      const waitNote: string =
        snapshot && snapshot.waitMs !== null && snapshot.waitMs >= 1000
          ? `, waited ${QueueJobContext.formatDuration(snapshot.waitMs)} in queue`
          : "";
      QueueJobContext.log(
        `Started "${snapshot?.jobName || "unknown"}" (timeout: ${QueueJobContext.formatDuration(limitInMS)}${waitNote}).`,
      );
    }

    try {
      const timeoutPromise: Promise<void> = new Promise<void>(
        (_resolve: () => void, reject: (reason: Error) => void) => {
          timer = setTimeout(() => {
            const initialMessage: string = hasJobContext
              ? QueueJobContext.buildTimeoutMessage({
                  timeoutInMS: limitInMS,
                })
              : "Job Timeout";

            const timedOut: TimeoutException = new TimeoutException(
              initialMessage,
            );

            if (hasJobContext) {
              const snapshot: QueueJobContextSnapshot | null =
                QueueJobContext.getCurrent();
              const phaseNote: string = snapshot?.currentPhase
                ? ` (last step: ${snapshot.currentPhase})`
                : "";
              QueueJobContext.log(
                `Time limit of ${QueueJobContext.formatDuration(limitInMS)} reached — waiting up to ${QueueJobContext.formatDuration(JOB_DEADLINE_GRACE_MS)} grace for in-flight work to finish${phaseNote}.`,
              );
            }

            deadline.end(timedOut);

            timer = setTimeout(() => {
              if (hasJobContext) {
                const finalMessage: string =
                  QueueJobContext.buildTimeoutMessage({
                    timeoutInMS: limitInMS,
                  });
                timedOut.message = finalMessage;
                QueueJobContext.log(finalMessage);
              }

              reject(timedOut);
            }, JOB_DEADLINE_GRACE_MS);
          }, limitInMS);
        },
      );

      await Promise.race([timeoutPromise, jobCallback(deadline)]);
    } finally {
      /*
       * A settled job no longer needs its deadline or its grace. Leaving
       * the timer alive retains its async context until it fires and
       * schedules needless callbacks for every completed job. This also
       * covers synchronous throws from jobCallback.
       */
      if (timer !== undefined) {
        clearTimeout(timer);
      }
    }
  }
}
