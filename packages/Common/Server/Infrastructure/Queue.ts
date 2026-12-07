import { AppVersion, QueueDashboardSecret } from "../EnvironmentConfig";
import Dictionary from "../../Types/Dictionary";
import { JSONObject } from "../../Types/JSON";
import {
  Queue as BullQueue,
  Job,
  JobsOptions,
  KeepJobs,
  RepeatableJob,
} from "bullmq";
import { ExpressAdapter } from "@bull-board/express";
import { createBullBoard } from "@bull-board/api";
import { BullMQAdapter } from "@bull-board/api/bullMQAdapter";
import { ExpressRouter } from "../Utils/Express";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import QueueJobTraceContext from "../Utils/Telemetry/QueueJobTraceContext";
import logger from "../Utils/Logger";
import Telemetry from "../Utils/Telemetry";
import AppMetrics from "../Utils/Telemetry/AppMetrics";
import type { Attributes, ObservableResult } from "@opentelemetry/api";
import Redis, { ClientType } from "./Redis";
import QueueUnavailable from "./QueueUnavailable";

export enum QueueName {
  Workflow = "Workflow",
  Worker = "Worker",
  /*
   * Latency-sensitive / life-critical crons (on-call paging, escalations,
   * heartbeat & online-status checks, SLA checks). Isolated from general
   * batch crons and subscriber fan-outs so head-of-line blocking can never
   * delay paging (#11749).
   */
  WorkerCritical = "WorkerCritical",
  /*
   * StatusPage subscriber fan-outs, status page reports, email rollups, and
   * bulk notification chunk jobs. Isolated so a 100k-subscriber burst never
   * starves crons or on-call paging (#11749).
   */
  WorkerNotifications = "WorkerNotifications",
  Telemetry = "Telemetry",
  /*
   * Probe check results (single and batched), monitor tests, SNMP traps,
   * network device polls, incoming emails, server monitor reports, and
   * incoming request monitors. Isolated from bulk OTLP telemetry so a
   * telemetry flood can never starve active monitoring (#11744).
   */
  MonitorIngest = "MonitorIngest",
  /*
   * Scheduled telemetry monitor evaluations (log, trace, metric, exception,
   * profile, security-event, LLM, PromQL). Isolated on its own queue and
   * worker concurrency pool so slow ClickHouse reads can never exhaust OTLP
   * or probe ingest slots (#9237, #11744).
   */
  TelemetryMonitorEvaluation = "TelemetryMonitorEvaluation",
  /*
   * Browser and mobile session replay chunk decoding, scrubbing, and storage.
   * Isolated on its own queue with native BullMQ concurrency instead of
   * parking inside Telemetry worker slots (#11744).
   */
  SessionReplay = "SessionReplay",
  Runbook = "Runbook",
  /*
   * Outbound marketing conversion webhooks. Data-carrying (the job holds the
   * whole event), unlike Worker, which looks its function up by name. Nothing
   * stores these events, so this queue is the only thing that survives a
   * receiver being briefly unreachable.
   */
  MarketingEvent = "MarketingEvent",
  /*
   * AI investigations, remediation plans and executions, and insight triage
   * (AIInvestigationQueue): each job names a Queued AIRun for a worker-role
   * server to claim and run. The run row is the durable record, so a job
   * lost here is sent again by the queue's poller.
   */
  AIInvestigation = "AIInvestigation",
  /*
   * What a new incident or alert sets off after its first steps: its
   * channels, "Created", SLA, reminders, AI and remediation
   * (RecordCreatedFollowUp, #12323). One job per record, queued as it is
   * created, which also takes over the record's first steps - its pages
   * among them - when the server that made it stops before they are done.
   * On its own queue and concurrency, so a storm's chat traffic is bounded
   * per worker and never holds up another queue's jobs.
   */
  RecordCreatedFollowUp = "RecordCreatedFollowUp",
  /*
   * Audit log entries (AuditLogWriteQueue, #12230): each job carries the
   * entries an audited change recorded, for a worker to store, so the change
   * no longer waits for ClickHouse to write them. Data-carrying, and the only
   * copy of its entries until a worker has stored them.
   */
  AuditLogWrite = "AuditLogWrite",
}

export type QueueJob = Job;
type BullBoardQueues = Parameters<typeof createBullBoard>[0]["queues"];

export type QueueStats = {
  waiting: number;
  active: number;
  completed: number;
  failed: number;
  delayed: number;
  scheduled: number;
  repeatable: number;
  total: number;
};

/*
 * BullMQ parks each registered recurring job scheduler's next-fire placeholder
 * inside the `delayed` sorted set, so raw `delayed` mixes genuine retry/backoff
 * or one-off deferred jobs with healthy recurring schedules. Separating them
 * keeps genuine delayed work visible and prevents healthy cron schedules from
 * looking like stuck delayed jobs. Clamped at 0 for the brief promotion window
 * where due cron placeholders have moved into `waiting` before their successor
 * placeholder is created.
 */
export function splitDelayedAndScheduledCounts(
  rawDelayedCount: number,
  schedulerCount: number,
): { delayed: number; scheduled: number } {
  const safeRawDelayed: number = Math.max(0, rawDelayedCount || 0);
  const safeScheduled: number = Math.max(0, schedulerCount || 0);

  return {
    delayed: Math.max(0, safeRawDelayed - safeScheduled),
    scheduled: safeScheduled,
  };
}

/*
 * The most jobs one addBulk sends (#12156). BullMQ writes a bulk add's
 * jobs to Valkey as one pipeline, on the connection every queue of the
 * process shares, and holds each job until every reply is back: a fan-out
 * over tens of thousands of projects goes a thousand at a time, so no other
 * queue's call waits behind all of it.
 */
export const MAX_JOBS_PER_BULK_ADD: number = 1000;

export interface QueueBulkJobInput {
  jobId: string;
  jobName: string;
  data: JSONObject;
  options?: {
    delayInMs?: number | undefined;
    attempts?: number | undefined;
    backoffDelayInMs?: number | undefined;
    priority?: number | undefined;
    removeWhenDone?: boolean | undefined;
    deduplication?:
      | { id: string; keepLastIfActive?: boolean | undefined }
      | undefined;
    /*
     * Put at the head of the queue, to run before the jobs already waiting:
     * for a job queued by one that waited its turn in the queue already (the
     * owner notification jobs' dispatcher, #12153), which would otherwise
     * wait a second time.
     */
    lifo?: boolean | undefined;
  };
}

// A schedule this process registered, as it keeps it to put back.
interface HeldSchedule {
  jobName: string;
  data: JSONObject;
  options: JobsOptions;
}

// The schedules of a queue this process holds, as a refresh claimed them.
interface HeldSchedulesOfQueue {
  queueName: QueueName;
  held: Array<HeldSchedule>;
  // Who claimed each last before this refresh: its release, or null.
  claimedBefore: Map<string, string | null>;
}

export default class Queue {
  private static queueDict: Dictionary<BullQueue> = {};
  // The queues on the fail-fast client, by name (getQueueForAdd).
  private static failFastQueueDict: Dictionary<BullQueue> = {};
  // Coalesce concurrent getRepeatableJobs() calls during boot (~287 crons -> 1 Redis call).
  private static inFlightRepeatableJobs: Dictionary<Promise<RepeatableJob[]>> =
    {};
  // track queues we have already run initial cleanup on
  private static cleanedQueueNames: Set<string> = new Set<string>();
  private static queueSizeMetricRegistered: boolean = false;
  /*
   * Consolidate reconnect handling to a single "ready" listener per ioredis
   * client (all 11 queues share Redis.getBullMqClient() in production), so
   * attaching reconnect handling never hits Node's EventEmitter
   * MaxListenersExceededWarning.
   */
  private static reconnectQueuesByClient: WeakMap<
    Awaited<BullQueue["client"]>,
    Set<QueueName>
  > = new WeakMap<Awaited<BullQueue["client"]>, Set<QueueName>>();
  // store repeatable jobs to re-add on reconnect
  private static repeatableJobs: Dictionary<
    Dictionary<{
      jobName: string;
      data: JSONObject;
      options: JobsOptions;
    }>
  > = {};

  /*
   * Optional per-queue veto on the reconnect re-add below. The registry is
   * per process, so a pod that registered a repeatable keeps it after another
   * pod (or a delete) removed it; a queue whose schedules are owned by
   * persisted state can say "no longer wanted" here instead of resurrecting it.
   */
  private static reconnectGuards: Dictionary<
    (jobName: string, cronPattern?: string) => Promise<boolean>
  > = {};

  public static setReconnectGuard(
    queueName: QueueName,
    isStillWanted: (jobName: string, cronPattern?: string) => Promise<boolean>,
  ): void {
    this.reconnectGuards[queueName] = isStillWanted;
  }

  /*
   * A queue whose schedules belong to persisted state, not to the process
   * that registered them, puts them back itself when Valkey comes back: the
   * Workflow queue's owner reads them from the Workflow rows, in one process
   * (WorkflowScheduleReconciler). Its handler runs on every reconnect in
   * place of the registry below, which no process keeps for such a queue:
   * with every process replaying what it registered, a Valkey restart re-added
   * every schedule once per process.
   */
  private static reconnectHandlers: Dictionary<() => Promise<void>> = {};

  public static setReconnectHandler(
    queueName: QueueName,
    handler: () => Promise<void>,
  ): void {
    this.reconnectHandlers[queueName] = handler;

    // Whatever this process registered before is put back by the handler too.
    delete this.repeatableJobs[queueName];
  }

  // A removed repeatable must also leave the reconnect registry.
  private static forgetRepeatable(queueName: QueueName, jobName: string): void {
    const jobs: Dictionary<{ jobName: string }> | undefined =
      this.repeatableJobs[queueName];

    for (const jobId in jobs) {
      if (jobs[jobId]?.jobName === jobName) {
        delete jobs[jobId];
      }
    }
  }

  /*
   * Schedule claims.
   *
   * The Worker queue's schedules belong to code: every OneUptime process
   * registers the same crons when it starts (RunCron). So a schedule that no
   * process registers any more - a cron an earlier release renamed or
   * removed, or one a newer release added before the installation went back
   * to an older one - stays in Redis and keeps firing, with no process that
   * can run it. And while servers of two releases share one Redis (a rolling
   * upgrade, a rollout that stalls), a worker gets runs of crons its release
   * does not have.
   *
   * So a process claims every schedule it registers: before the schedule is
   * written, every minute for as long as it runs, and before it re-adds its
   * schedules when Redis comes back. A claim holds the release of the process
   * that made it and lapses ten minutes after it was last made. A schedule
   * nobody claims belongs to no running process and can be retired
   * (retireUnclaimedSchedule); one claimed by another release tells a worker
   * that has no job by that name which release does.
   *
   * Only the Worker queue: a Workflow schedule belongs to its Workflow row,
   * and the process that registered it may be long gone while it is still
   * wanted.
   */
  public static readonly SCHEDULE_CLAIM_TTL_MS: number = 10 * 60 * 1000;

  public static readonly SCHEDULE_CLAIM_REFRESH_INTERVAL_MS: number = 60 * 1000;

  private static scheduleClaimRefreshTimer: ReturnType<
    typeof setInterval
  > | null = null;

  /*
   * Every schedule this process held at a refresh. One is looked for in
   * Valkey from the refresh after it was registered (restoreMissingSchedules),
   * so one the process is still writing as it starts is never taken for
   * missing. Weak, so an entry the process no longer holds is not kept here.
   */
  private static schedulesHeldAtARefresh: WeakSet<HeldSchedule> =
    new WeakSet<HeldSchedule>();

  private static getScheduleClaimedQueues(): ReadonlyArray<QueueName> {
    return [
      QueueName.Worker,
      QueueName.WorkerCritical,
      QueueName.WorkerNotifications,
    ];
  }

  public static isScheduleClaimedQueue(queueName: QueueName): boolean {
    return this.getScheduleClaimedQueues().includes(queueName);
  }

  private static getScheduleClaimKey(
    queueName: QueueName,
    jobName: string,
  ): string {
    return `queue:schedule-claim:${queueName}:${jobName}`;
  }

  /*
   * Left for a short while when a schedule nobody claimed is retired. A
   * process that registered that schedule in the moment between the check
   * and the removal finds it at its next refresh and adds the schedule again
   * (restoreRetiredSchedules), so no cron is lost to that race.
   */
  private static getRetiredScheduleKey(
    queueName: QueueName,
    jobName: string,
  ): string {
    return `queue:schedule-retired:${queueName}:${jobName}`;
  }

  private static async claimSchedules(
    queueName: QueueName,
    jobNames: Array<string>,
  ): Promise<void> {
    if (!this.isScheduleClaimedQueue(queueName) || jobNames.length === 0) {
      return;
    }

    const client: Awaited<BullQueue["client"]> =
      await this.getQueue(queueName).client;

    const pipeline: ReturnType<typeof client.pipeline> = client.pipeline();

    for (const jobName of new Set<string>(jobNames)) {
      pipeline.set(
        this.getScheduleClaimKey(queueName, jobName),
        AppVersion,
        "PX",
        this.SCHEDULE_CLAIM_TTL_MS,
      );
    }

    const results: Array<[Error | null, unknown]> | null =
      await pipeline.exec();

    for (const [error] of results || []) {
      if (error) {
        throw error;
      }
    }
  }

  /*
   * A claim that cannot be written must not keep the schedule from being
   * added: the schedule is what makes the cron run, and the next refresh
   * writes the claim.
   */
  private static async claimSchedulesOrLog(
    queueName: QueueName,
    jobNames: Array<string>,
  ): Promise<void> {
    try {
      await this.claimSchedules(queueName, jobNames);
    } catch (err) {
      logger.error(
        `Could not claim the schedule of ${jobNames.join(", ")} on queue ${queueName}; the next refresh will`,
      );
      logger.error(err);
    }
  }

  private static startScheduleClaimRefresh(): void {
    if (this.scheduleClaimRefreshTimer) {
      return;
    }

    this.scheduleClaimRefreshTimer = setInterval(() => {
      void this.refreshScheduleClaims();
    }, this.SCHEDULE_CLAIM_REFRESH_INTERVAL_MS);

    // A claim is no reason to keep a process alive.
    this.scheduleClaimRefreshTimer.unref?.();
  }

  /*
   * Claims again every schedule this process holds, and puts back any that
   * Valkey lost (restoreMissingSchedules). Never throws.
   */
  public static async refreshScheduleClaims(): Promise<void> {
    // What each queue holds, for restoreMissingSchedules once all are claimed.
    const heldByQueue: Array<HeldSchedulesOfQueue> = [];

    for (const queueName of this.getScheduleClaimedQueues()) {
      const held: Array<{
        jobName: string;
        data: JSONObject;
        options: JobsOptions;
      }> = Object.values(this.repeatableJobs[queueName] || {}).filter(
        (
          entry:
            | { jobName: string; data: JSONObject; options: JobsOptions }
            | undefined,
        ): entry is {
          jobName: string;
          data: JSONObject;
          options: JobsOptions;
        } => {
          return Boolean(entry);
        },
      );

      if (held.length === 0) {
        continue;
      }

      try {
        /*
         * Who claimed each last, read before this process claims them
         * again: one another release claims is left to it (#12935).
         */
        const claimedBefore: Map<string, string | null> =
          await this.readScheduleClaims(queueName, held);

        await this.claimSchedules(
          queueName,
          held.map((entry: { jobName: string }) => {
            return entry.jobName;
          }),
        );

        await this.restoreRetiredSchedules(queueName, held);

        heldByQueue.push({ queueName, held, claimedBefore });
      } catch (err) {
        logger.error(
          `Could not refresh the schedule claims on queue ${queueName}`,
        );
        logger.error(err);
      }
    }

    await this.restoreMissingSchedules(heldByQueue);
  }

  private static async restoreRetiredSchedules(
    queueName: QueueName,
    held: Array<{ jobName: string; data: JSONObject; options: JobsOptions }>,
  ): Promise<void> {
    const jobNames: Array<string> = Array.from(
      new Set<string>(
        held.map((entry: { jobName: string }) => {
          return entry.jobName;
        }),
      ),
    );

    const queue: BullQueue = this.getQueue(queueName);
    const client: Awaited<BullQueue["client"]> = await queue.client;

    const retired: Array<string | null> = await client.mget(
      jobNames.map((jobName: string) => {
        return this.getRetiredScheduleKey(queueName, jobName);
      }),
    );

    for (let index: number = 0; index < jobNames.length; index++) {
      if (retired[index] === null || retired[index] === undefined) {
        continue;
      }

      const jobName: string = jobNames[index] as string;

      for (const entry of held) {
        if (entry.jobName === jobName) {
          await queue.add(entry.jobName, entry.data, entry.options);
        }
      }

      await client.del(this.getRetiredScheduleKey(queueName, jobName));

      logger.info(
        `Added the schedule of ${jobName} on queue ${queueName} again: a worker that has no job by that name retired it while this process was registering it.`,
      );
    }
  }

  // Who claimed each held schedule last: its release, or null.
  private static async readScheduleClaims(
    queueName: QueueName,
    held: Array<HeldSchedule>,
  ): Promise<Map<string, string | null>> {
    const jobNames: Array<string> = Array.from(
      new Set<string>(
        held.map((entry: HeldSchedule) => {
          return entry.jobName;
        }),
      ),
    );

    const client: Awaited<BullQueue["client"]> =
      await this.getQueue(queueName).client;

    const claims: Array<string | null> = await client.mget(
      jobNames.map((jobName: string) => {
        return this.getScheduleClaimKey(queueName, jobName);
      }),
    );

    const claimedBy: Map<string, string | null> = new Map<
      string,
      string | null
    >();

    jobNames.forEach((jobName: string, index: number) => {
      claimedBy.set(jobName, claims[index] ?? null);
    });

    return claimedBy;
  }

  /*
   * Schedules Valkey lost while this process runs (#12935).
   *
   * A process put its schedules back only when its connection to Valkey
   * became ready again. One lost while the connection stayed up - to a
   * FLUSHALL or FLUSHDB, to eviction by a Valkey whose maxmemory-policy is
   * not noeviction, to a removal in the queue dashboard, or a put-back that
   * failed - stayed gone until the process restarted, and its job never ran
   * again, with nothing to say so. So every refresh looks for each schedule
   * this process held at its last refresh, and adds back each that no Worker
   * queue has: a job has one schedule, on one of them, so a job a newer
   * release moved to another queue is not put back on the one it left.
   *
   * Not put back: one another release claimed before this refresh, which
   * schedules that job its own way; one marked retired, which
   * restoreRetiredSchedules decides about; and one the queue's guard no
   * longer wants, which this process lets go of, as it does when Valkey
   * comes back. Each one put back is said once, at error. One that cannot
   * be put back is missing still, and the next refresh tries again. Never
   * throws.
   */
  private static async restoreMissingSchedules(
    heldByQueue: Array<HeldSchedulesOfQueue>,
  ): Promise<void> {
    const lookedFor: Array<HeldSchedulesOfQueue> = [];

    for (const heldOfQueue of heldByQueue) {
      const heldBefore: Array<HeldSchedule> = heldOfQueue.held.filter(
        (entry: HeldSchedule): boolean => {
          const wasHeld: boolean = this.schedulesHeldAtARefresh.has(entry);

          this.schedulesHeldAtARefresh.add(entry);

          return wasHeld;
        },
      );

      if (heldBefore.length > 0) {
        lookedFor.push({ ...heldOfQueue, held: heldBefore });
      }
    }

    if (lookedFor.length === 0) {
      return;
    }

    let scheduledJobNames: Set<string>;

    try {
      scheduledJobNames = await this.readScheduledJobNames();
    } catch (err) {
      logger.error(
        "Could not read the schedules of the Worker queues from Valkey, to put back any it lost; the next refresh reads them again, in a minute.",
      );
      logger.error(err);
      return;
    }

    for (const heldOfQueue of lookedFor) {
      try {
        await this.restoreMissingSchedulesOf(heldOfQueue, scheduledJobNames);
      } catch (err) {
        logger.error(
          `Could not put back the schedules Valkey lost on queue ${heldOfQueue.queueName}; the next refresh tries again, in a minute.`,
        );
        logger.error(err);
      }
    }
  }

  // The names of the jobs scheduled on the Worker queues: one read of each.
  private static async readScheduledJobNames(): Promise<Set<string>> {
    const jobNames: Set<string> = new Set<string>();

    for (const queueName of this.getScheduleClaimedQueues()) {
      const repeatableJobs: RepeatableJob[] =
        await this.getQueue(queueName).getRepeatableJobs();

      for (const repeatableJob of repeatableJobs) {
        jobNames.add(repeatableJob.name);
      }
    }

    return jobNames;
  }

  private static async restoreMissingSchedulesOf(
    heldOfQueue: HeldSchedulesOfQueue,
    scheduledJobNames: Set<string>,
  ): Promise<void> {
    const queueName: QueueName = heldOfQueue.queueName;

    const missing: Array<HeldSchedule> = heldOfQueue.held.filter(
      (entry: HeldSchedule): boolean => {
        const claimedBy: string | null =
          heldOfQueue.claimedBefore.get(entry.jobName) ?? null;

        return (
          !scheduledJobNames.has(entry.jobName) &&
          (claimedBy === null || claimedBy === AppVersion)
        );
      },
    );

    if (missing.length === 0) {
      return;
    }

    const queue: BullQueue = this.getQueue(queueName);
    const client: Awaited<BullQueue["client"]> = await queue.client;

    const retired: Array<string | null> = await client.mget(
      missing.map((entry: HeldSchedule) => {
        return this.getRetiredScheduleKey(queueName, entry.jobName);
      }),
    );

    const notAdded: Array<string> = [];
    let firstError: unknown = null;

    for (let index: number = 0; index < missing.length; index++) {
      const entry: HeldSchedule = missing[index] as HeldSchedule;

      if (retired[index] !== null && retired[index] !== undefined) {
        continue;
      }

      if (!(await this.isScheduleStillWanted(queueName, entry))) {
        this.forgetRepeatable(queueName, entry.jobName);
        continue;
      }

      try {
        // Claimed by this refresh a moment ago, before it exists again.
        await queue.add(entry.jobName, entry.data, entry.options);

        logger.error(
          `On queue ${queueName}, the schedule of ${entry.jobName} was missing from Valkey and was added again. Valkey loses schedules to a FLUSHALL or FLUSHDB, to eviction when its maxmemory-policy is not noeviction, and to a removal in the queue dashboard.`,
        );
      } catch (err) {
        notAdded.push(entry.jobName);
        firstError = firstError ?? err;
      }
    }

    if (notAdded.length > 0) {
      logger.error(
        `The schedules of ${notAdded.join(", ")} on queue ${queueName} are missing from Valkey and could not be added again; the next refresh tries again, in a minute.`,
      );
      logger.error(firstError);
    }
  }

  /*
   * Whether the queue's guard (setReconnectGuard) still wants a schedule
   * this process holds. One that cannot answer wants it, as when Valkey
   * comes back: a schedule lost stays lost otherwise.
   */
  private static async isScheduleStillWanted(
    queueName: QueueName,
    entry: HeldSchedule,
  ): Promise<boolean> {
    const guard:
      | ((jobName: string, cronPattern?: string) => Promise<boolean>)
      | undefined = this.reconnectGuards[queueName];

    if (!guard) {
      return true;
    }

    try {
      return await guard(
        entry.jobName,
        (entry.options.repeat as { pattern?: string } | undefined)?.pattern,
      );
    } catch (err) {
      logger.error(
        `Could not check repeatable job ${entry.jobName} on queue ${queueName} before adding it again, adding it anyway`,
      );
      logger.error(err);
      return true;
    }
  }

  /*
   * The release of the process that claimed `jobName`'s schedule last, or
   * null when no running process has claimed it for SCHEDULE_CLAIM_TTL_MS.
   */
  @CaptureSpan()
  public static async getScheduleClaim(
    queueName: QueueName,
    jobName: string,
  ): Promise<string | null> {
    const client: Awaited<BullQueue["client"]> =
      await this.getQueue(queueName).client;

    return await client.get(this.getScheduleClaimKey(queueName, jobName));
  }

  /*
   * Removes the schedules named `jobName` unless a running process claims
   * them. Returns the release of the process that claims them (and removes
   * nothing), or null and how many schedules were removed.
   *
   * Call it only for a name this process has no job for: a worker that can
   * run the job keeps its schedule whoever claims it. Or for a job this
   * process runs only when a dispatcher queues it, with no schedule of its
   * own (the Workers' JobDictionary.isDispatched): no process of this
   * release schedules it, so the schedule is an earlier release's.
   */
  @CaptureSpan()
  public static async retireUnclaimedSchedule(
    queueName: QueueName,
    jobName: string,
  ): Promise<{ claimedBy: string | null; removedCount: number }> {
    if (!this.isScheduleClaimedQueue(queueName) || !jobName) {
      return { claimedBy: null, removedCount: 0 };
    }

    const claimedBy: string | null = await this.getScheduleClaim(
      queueName,
      jobName,
    );

    if (claimedBy !== null) {
      return { claimedBy, removedCount: 0 };
    }

    const removedCount: number = await this.removeSchedulesNamed(
      queueName,
      jobName,
    );

    if (removedCount > 0) {
      const client: Awaited<BullQueue["client"]> =
        await this.getQueue(queueName).client;

      await client.set(
        this.getRetiredScheduleKey(queueName, jobName),
        AppVersion,
        "PX",
        this.SCHEDULE_CLAIM_TTL_MS,
      );
    }

    return { claimedBy: null, removedCount };
  }

  // BullMQ rejects custom IDs containing colons, so normalize them early.
  private static sanitizeJobId(jobId: string): string {
    return jobId.replace(/:/g, "-");
  }

  private static async readdRepeatableJobsForQueues(
    queueNames: Array<QueueName>,
  ): Promise<void> {
    for (const queueName of queueNames) {
      const queue: BullQueue | undefined = this.queueDict[queueName];
      if (!queue) {
        continue;
      }

      const reconnectHandler: (() => Promise<void>) | undefined =
        Queue.reconnectHandlers[queueName];

      if (reconnectHandler) {
        // Its owner puts its schedules back (setReconnectHandler).
        try {
          await reconnectHandler();
        } catch (err: unknown) {
          logger.error(
            `Could not put the schedules of queue ${queueName} back after Valkey reconnected`,
          );
          logger.error(err);
        }

        continue;
      }

      logger.debug(`Queue ${queueName} reconnected, re-adding repeatable jobs`);
      const jobs:
        | Dictionary<{
            jobName: string;
            data: JSONObject;
            options: JobsOptions;
          }>
        | undefined = Queue.repeatableJobs[queueName];
      if (jobs) {
        for (const jobId in jobs) {
          const job:
            | { jobName: string; data: JSONObject; options: JobsOptions }
            | undefined = jobs[jobId];
          if (job) {
            try {
              const guard:
                | ((jobName: string, cronPattern?: string) => Promise<boolean>)
                | undefined = Queue.reconnectGuards[queueName];

              /*
               * The guard sees the registered cron too: a stale pod must not
               * replay cron A for a workflow since changed to cron B.
               */
              const registeredPattern: string | undefined = (
                job.options.repeat as { pattern?: string } | undefined
              )?.pattern;

              let isStillWanted: boolean = true;

              if (guard) {
                /*
                 * A guard that cannot answer (say its database is down)
                 * re-adds, as before guards existed: a schedule Valkey lost
                 * would otherwise stay lost, with nothing to say so, while
                 * one re-added in error is removed by its owner later.
                 */
                try {
                  isStillWanted = await guard(job.jobName, registeredPattern);
                } catch (err: unknown) {
                  logger.error(
                    `Could not check repeatable job ${job.jobName} on queue ${queueName} before re-adding it, re-adding it anyway`,
                  );
                  logger.error(err);
                }
              }

              if (!isStillWanted) {
                delete jobs[jobId];
                continue;
              }

              // Claimed before it exists again (see Schedule claims).
              await Queue.claimSchedulesOrLog(queueName, [job.jobName]);

              logger.debug(
                `Re-adding repeatable job ${job.jobName} to queue ${queueName}`,
              );
              await queue.add(job.jobName, job.data, job.options);
            } catch (err: unknown) {
              logger.error("Error re-adding repeatable job");
              logger.error(err);
            }
          }
        }
      }
    }
  }

  private static async setupReconnectListener(
    queue: BullQueue,
    queueName: QueueName,
  ): Promise<void> {
    const client: Awaited<typeof queue.client> = await queue.client;
    let trackedQueues: Set<QueueName> | undefined =
      this.reconnectQueuesByClient.get(client);

    if (trackedQueues) {
      trackedQueues.add(queueName);
      return;
    }

    trackedQueues = new Set<QueueName>([queueName]);
    this.reconnectQueuesByClient.set(client, trackedQueues);

    const registeredQueues: Set<QueueName> = trackedQueues;
    client.on("ready", async () => {
      await Queue.readdRepeatableJobsForQueues(Array.from(registeredQueues));
    });
  }

  /*
   * How many finished jobs a queue keeps in Valkey, and for how long. BullMQ
   * applies it as each job finishes, to the queue's whole completed or
   * failed set.
   *
   *   - High-volume telemetry queues keep 50 of each.
   *   - The Workflow queue keeps 100 completed runs for an hour, and 100
   *     failed ones for a day (#12155). A run's job carries what its trigger
   *     started with (a webhook's body, a record, an email), and its
   *     WorkflowLog row is the record people read. 500 finished runs kept
   *     with no age limit were up to 500 such payloads, in a Valkey that
   *     refuses every write once it is full. A day of failures is what the
   *     startup sweep keeps of every queue's
   *     (FAILED_JOB_STARTUP_CLEANUP_GRACE_MS).
   *   - The audit log's queue (AuditLogWrite, #12230) keeps no completed job:
   *     its entries are in ClickHouse, and a copy of who changed what has no
   *     business staying in Valkey. It keeps 10,000 failed jobs: one that
   *     failed every try (AuditLogWriteQueue.JOB_ATTEMPTS, about a day)
   *     holds entries ClickHouse never stored. The startup sweep leaves them
   *     (keepsFailedJobsOnStartup), so each is kept until a master admin
   *     retries or discards it on OneUptime Health (QueueFailedJobs, #12933),
   *     which says how many there are.
   *   - Every other queue keeps 500 completed and 100 failed.
   *
   * Read when the queue is made, so a test that renames a queue gets that
   * queue's retention.
   */
  public static getFinishedJobRetention(queueName: QueueName): {
    removeOnComplete: KeepJobs;
    removeOnFail: KeepJobs;
  } {
    if (
      queueName === QueueName.Telemetry ||
      queueName === QueueName.MonitorIngest ||
      queueName === QueueName.TelemetryMonitorEvaluation ||
      queueName === QueueName.SessionReplay
    ) {
      return {
        removeOnComplete: { count: 50 },
        removeOnFail: { count: 50 },
      };
    }

    if (queueName === QueueName.Workflow) {
      return {
        removeOnComplete: { age: 60 * 60, count: 100 },
        removeOnFail: { age: 24 * 60 * 60, count: 100 },
      };
    }

    if (queueName === QueueName.AuditLogWrite) {
      return {
        removeOnComplete: { count: 0 },
        removeOnFail: { count: 10_000 },
      };
    }

    return {
      removeOnComplete: { count: 500 },
      removeOnFail: { count: 100 },
    };
  }

  /*
   * Whether the startup sweep leaves every failed job of `queueName`, however
   * old: each holds what is stored nowhere else, so it is kept - up to the
   * queue's count (getFinishedJobRetention) - until a master admin retries
   * or discards it on OneUptime Health (QueueFailedJobs, #12933). The audit
   * log's: a failed job holds entries ClickHouse never stored, and every
   * deploy, restart or scale-up a day after it failed deleted them for good.
   *
   * Read when the sweep runs, as getFinishedJobRetention, so a test that
   * renames the queue gets the same.
   */
  public static keepsFailedJobsOnStartup(queueName: QueueName): boolean {
    return queueName === QueueName.AuditLogWrite;
  }

  public static getQueue(queueName: QueueName): BullQueue {
    // check if the queue is already created
    if (this.queueDict[queueName]) {
      return this.queueDict[queueName] as BullQueue;
    }

    const connection: ReturnType<typeof Redis.getBullMQConnection> =
      typeof Redis.getBullMQConnection === "function"
        ? Redis.getBullMQConnection()
        : Redis.getRedisOptions();

    const queue: BullQueue = new BullQueue(queueName, {
      connection,
      skipVersionCheck: true,
      // Keep BullMQ data under control to avoid Redis bloat
      defaultJobOptions: {
        ...this.getFinishedJobRetention(queueName),
      },
      /*
       * Cap the event stream tightly — no QueueEvents consumers listen to these
       * streams, so keeping 1000 entries per queue wastes Valkey RAM and XADD CPU.
       */
      streams: {
        events: { maxLen: 50 },
      },
    });

    // save it to the dictionary
    this.queueDict[queueName] = queue;

    // Register the observable gauge once any queue exists in this process.
    this.registerQueueSizeMetric();

    // Add event listener to re-add repeatable jobs on reconnect
    this.setupReconnectListener(queue, queueName).catch((err: unknown) => {
      logger.error("Error setting up reconnect listener for queue");
      logger.error(err);
    });

    /*
     * Lazy fallback for the startup sweep: the first time a queue is created in
     * this process, kick off its once-per-process terminal-job cleanup. The
     * eager path (cleanAllQueuesOnStartup, called at service boot) normally
     * wins; whichever runs first is the only one to sweep, via the gate inside
     * cleanQueueOnStartup(). Fire and forget so it never blocks enqueue.
     */
    void this.cleanQueueOnStartup(queueName);

    return queue;
  }

  /*
   * The queue a job is added to. One added outside a queue job goes through
   * the fail-fast client once it is ready, and is refused with a
   * QueueUnavailableException while the queue Valkey is away
   * (QueueUnavailable, #12923). Every other add - one made inside a queue
   * job, a schedule, a run at startup (waitsForValkey) - goes through the
   * shared client, and waits for the queue Valkey as before.
   */
  private static async getQueueForAdd(
    queueName: QueueName,
    add: { jobCount: number; waitsForValkey: boolean },
  ): Promise<BullQueue> {
    const queue: BullQueue = this.getQueue(queueName);

    if (
      !QueueUnavailable.isRefusedWhileAway({
        waitsForValkey: add.waitsForValkey,
      })
    ) {
      return queue;
    }

    let client: ClientType | null = null;

    try {
      client = await QueueUnavailable.getReadyClient();
    } catch (err) {
      this.recordQueueEnqueueMetric(queueName, "error", add.jobCount);
      throw err;
    }

    if (!client) {
      return queue;
    }

    const known: BullQueue | undefined = this.failFastQueueDict[queueName];

    if (known && known.opts.connection === client) {
      return known;
    }

    // As the shared client's queue is made (getQueue), on the other client.
    const failFastQueue: BullQueue = new BullQueue(queueName, {
      ...queue.opts,
      connection: client,
      // The shared client's queue wrote them.
      skipMetasUpdate: true,
    });

    // Said once for its client (Redis), and for a refused add (QueueUnavailable).
    failFastQueue.on("error", (err: Error) => {
      logger.debug(err);
    });

    this.failFastQueueDict[queueName] = failFastQueue;

    return failFastQueue;
  }

  /**
   * Eagerly sweeps stale terminal (completed/failed) jobs across every queue
   * at process startup. Completed jobs are swept immediately while failed jobs
   * newer than FAILED_JOB_STARTUP_CLEANUP_GRACE_MS (24 hours) are preserved so
   * KEDA scale-ups and rolling deploys never wipe forensic failure history
   * cluster-wide (#12024). Call once during service boot (see App/Index.ts).
   * Each queue is swept at most once per process via the cleanedQueueNames
   * gate, so this is safe to call alongside the lazy getQueue() path and from
   * any service role.
   */
  @CaptureSpan()
  public static async cleanAllQueuesOnStartup(): Promise<void> {
    await Promise.all(
      Object.values(QueueName).map((queueName: QueueName) => {
        return this.cleanQueueOnStartup(queueName);
      }),
    );
  }

  /*
   * How old (in ms) a completed or failed job must be before the startup sweep
   * removes it. Completed jobs can be swept immediately on startup (bounded by
   * batch size and max batches), whereas recent failed jobs are retained for
   * 24 hours so KEDA scale-ups and rolling restarts never erase recent failed
   * jobs from the Failed Jobs Inspector and support bundle cluster-wide.
   */
  public static readonly COMPLETED_JOB_STARTUP_CLEANUP_GRACE_MS: number = 0;
  public static readonly FAILED_JOB_STARTUP_CLEANUP_GRACE_MS: number =
    24 * 60 * 60 * 1000;
  // Number of jobs removed per clean() call; we loop until the state is drained.
  private static readonly STARTUP_CLEANUP_BATCH_SIZE: number = 1000;
  // Safety cap so a pathologically large backlog can't loop forever.
  private static readonly STARTUP_CLEANUP_MAX_BATCHES: number = 1000;

  /**
   * Removes stale terminal (completed/failed) jobs for a single queue, at most
   * once per process (gated by cleanedQueueNames). Drains in batches because
   * BullMQ's clean() caps each call at `limit` removals. Leaves live states
   * (waiting/active/delayed) and failed jobs newer than
   * FAILED_JOB_STARTUP_CLEANUP_GRACE_MS untouched, and every failed job of
   * a queue that keeps them (keepsFailedJobsOnStartup). Best-effort: any
   * error is logged and swallowed so a transient Redis hiccup at boot never
   * breaks queue setup.
   */
  private static async cleanQueueOnStartup(
    queueName: QueueName,
  ): Promise<void> {
    /*
     * Gate synchronously, before any await, so the lazy getQueue() trigger and
     * the eager cleanAllQueuesOnStartup() call can't both sweep the same queue.
     */
    if (this.cleanedQueueNames.has(queueName)) {
      return;
    }
    this.cleanedQueueNames.add(queueName);

    const queue: BullQueue = this.getQueue(queueName);

    const cleanupTargets: Array<{
      state: "completed" | "failed";
      graceMs: number;
    }> = [
      {
        state: "completed",
        graceMs: this.COMPLETED_JOB_STARTUP_CLEANUP_GRACE_MS,
      },
      {
        state: "failed",
        graceMs: this.FAILED_JOB_STARTUP_CLEANUP_GRACE_MS,
      },
    ];

    for (const { state, graceMs } of cleanupTargets) {
      // Kept until a master admin retries or discards them (#12933).
      if (state === "failed" && this.keepsFailedJobsOnStartup(queueName)) {
        continue;
      }

      try {
        let removedTotal: number = 0;

        for (
          let batch: number = 0;
          batch < this.STARTUP_CLEANUP_MAX_BATCHES;
          batch++
        ) {
          const removed: string[] = await queue.clean(
            graceMs,
            this.STARTUP_CLEANUP_BATCH_SIZE,
            state,
          );

          removedTotal += removed.length;

          // A short batch means the state is drained; stop looping.
          if (removed.length < this.STARTUP_CLEANUP_BATCH_SIZE) {
            break;
          }
        }

        if (removedTotal > 0) {
          logger.debug(
            `Queue ${queueName}: removed ${removedTotal} ${state} job(s) on startup`,
          );
        }
      } catch (err) {
        // Ignore cleanup errors to not impact normal flow.
        logger.debug(`Queue ${queueName}: startup ${state} cleanup failed`);
        logger.debug(err);
      }
    }
  }

  /**
   * Removes a one-off job by id, and also removes a repeatable whose repeat
   * KEY equals `jobId` (QueueWorkflow persists `job.repeatJobKey` on the
   * Workflow row and passes it back here).
   *
   * Note the asymmetry between the two removals, which is easy to get wrong:
   * BullMQ rejects custom job ids containing ":", so the job lookup must use
   * the sanitized id. But removeRepeatableByKey() expects the repeat KEY
   * exactly as it appears in the `bull:<queue>:repeat` zset (an md5 hash, or a
   * legacy "name:id:endDate:tz:pattern" string) — it ZREMs that exact member.
   * Sanitizing would mangle the legacy colon form into a member that does not
   * exist, and the removal would silently no-op. So the raw value is passed
   * through.
   *
   * To remove a repeatable by its job NAME (e.g. to retire a renamed cron),
   * use removeRepeatableByName() — passing a job name here does nothing.
   */
  @CaptureSpan()
  public static async removeJob(
    queueName: QueueName,
    jobId: string,
  ): Promise<void> {
    if (!jobId) {
      return;
    }

    const queue: BullQueue = this.getQueue(queueName);

    const sanitizedJobId: string = this.sanitizeJobId(jobId.toString());

    const job: Job | undefined = await queue.getJob(sanitizedJobId);

    if (job) {
      await job.remove();
    }

    /*
     * Remove an existing repeatable keyed by this value. Raw, not sanitized —
     * see the note above.
     */
    await queue.removeRepeatableByKey(jobId.toString());
  }

  /**
   * Removes every repeatable job DEFINITION on `queueName` whose job NAME is
   * `jobName`, and returns how many were removed. Idempotent: removing a name
   * that isn't registered is a no-op that returns 0.
   *
   * Why this cannot be done with removeJob(): BullMQ keys a repeatable by an
   * opaque `key` (the member of the `bull:<queue>:repeat` zset — an md5 hash),
   * never by the job's name. removeRepeatableByKey() ZREMs that exact member,
   * so handing it a job name (or a job id) matches nothing and silently
   * succeeds as a no-op. BullMQ's own docs say so:
   *
   *   "Removes a repeatable job by its key. Note that the key is the one used
   *    to store the repeatable job metadata and not one of the job iterations
   *    themselves. You can use "getRepeatableJobs" in order to get the keys."
   *
   * So the only supported name -> key path is to enumerate getRepeatableJobs()
   * and match on `.name`. Removing by key also deletes the already-materialized
   * next delayed iteration, so the job stops firing immediately.
   *
   * This exists to retire a RENAMED cron: RunCron registers a repeatable keyed
   * by the new name, and addJob() above only clears a pre-existing repeatable
   * that matches the NEW name — nothing clears the old one, so a renamed cron
   * leaves its old definition behind in Redis, firing forever.
   */
  @CaptureSpan()
  public static async removeRepeatableByName(
    queueName: QueueName,
    jobName: string,
  ): Promise<number> {
    if (!jobName) {
      return 0;
    }

    this.forgetRepeatable(queueName, jobName);

    return await this.removeSchedulesNamed(queueName, jobName);
  }

  private static getRepeatableJobsCoalesced(
    queueName: QueueName,
    queue: BullQueue,
  ): Promise<RepeatableJob[]> {
    let repeatableJobsPromise: Promise<RepeatableJob[]> | undefined =
      this.inFlightRepeatableJobs[queueName];

    if (!repeatableJobsPromise) {
      repeatableJobsPromise = queue.getRepeatableJobs().finally(() => {
        if (this.inFlightRepeatableJobs[queueName] === repeatableJobsPromise) {
          delete this.inFlightRepeatableJobs[queueName];
        }
      });
      this.inFlightRepeatableJobs[queueName] = repeatableJobsPromise;
    }

    return repeatableJobsPromise;
  }

  /*
   * The removal in Redis alone. Retiring a schedule nobody claims uses only
   * this: the worker that retires it does not hold it, and must not touch
   * the registry of a process that does.
   */
  private static async removeSchedulesNamed(
    queueName: QueueName,
    jobName: string,
  ): Promise<number> {
    const queue: BullQueue = this.getQueue(queueName);

    const repeatableJobs: RepeatableJob[] =
      await this.getRepeatableJobsCoalesced(queueName, queue);

    let removedCount: number = 0;

    for (const repeatableJob of repeatableJobs) {
      if (repeatableJob.name !== jobName) {
        continue;
      }

      // `.key` is the zset member BullMQ expects here — never the name or id.
      const isRemoved: boolean = await queue.removeRepeatableByKey(
        repeatableJob.key,
      );

      if (isRemoved) {
        removedCount++;
      }
    }

    return removedCount;
  }

  public static getInspectorRoute(): string {
    return "/worker/inspect/queue/:dashboardSecret";
  }

  @CaptureSpan()
  public static getQueueInspectorRouter(): ExpressRouter {
    const serverAdapter: ExpressAdapter = new ExpressAdapter();

    const queueAdapters: BullMQAdapter[] = Object.values(QueueName).map(
      (queueName: QueueName) => {
        return new BullMQAdapter(this.getQueue(queueName));
      },
    );

    createBullBoard({
      // Cast keeps compatibility until bull-board widens QueueJob.progress
      queues: queueAdapters as unknown as BullBoardQueues,
      serverAdapter: serverAdapter,
    });

    serverAdapter.setBasePath(
      this.getInspectorRoute().replace(
        "/:dashboardSecret",
        "/" + QueueDashboardSecret,
      ),
    );

    return serverAdapter.getRouter();
  }

  private static buildJobOptions(
    queueName: QueueName,
    sanitizedJobId: string,
    options?: {
      delayInMs?: number | undefined;
      attempts?: number | undefined;
      backoffDelayInMs?: number | undefined;
      priority?: number | undefined;
      removeWhenDone?: boolean | undefined;
      deduplication?:
        | { id: string; keepLastIfActive?: boolean | undefined }
        | undefined;
      lifo?: boolean | undefined;
    },
  ): JobsOptions {
    const optionsObject: JobsOptions = {
      jobId: sanitizedJobId,
    };

    if (options && options.delayInMs && options.delayInMs > 0) {
      optionsObject.delay = options.delayInMs;
    }

    const defaultRetryAttempts: number =
      queueName === QueueName.Telemetry ||
      queueName === QueueName.MonitorIngest ||
      queueName === QueueName.TelemetryMonitorEvaluation ||
      queueName === QueueName.SessionReplay
        ? 3
        : 1;
    const attempts: number = options?.attempts ?? defaultRetryAttempts;

    if (attempts > 1) {
      optionsObject.attempts = attempts;
      optionsObject.backoff = {
        type: "exponential",
        delay: options?.backoffDelayInMs ?? 5000,
      };
    }

    if (options?.priority && options.priority > 0) {
      optionsObject.priority = options.priority;
    }

    if (options?.removeWhenDone) {
      optionsObject.removeOnComplete = true;
      optionsObject.removeOnFail = true;
    }

    if (options?.deduplication?.id) {
      optionsObject.deduplication = {
        id: this.sanitizeJobId(options.deduplication.id),
        keepLastIfActive: options.deduplication.keepLastIfActive ?? false,
      };
    }

    if (options?.lifo) {
      optionsObject.lifo = true;
    }

    return optionsObject;
  }

  @CaptureSpan()
  public static async addJob(
    queueName: QueueName,
    jobId: string,
    jobName: string,
    data: JSONObject,
    options?: {
      scheduleAt?: string | undefined;
      repeatableKey?: string | undefined;
      /**
       * One-off delay in milliseconds before the job becomes eligible to run.
       * Mutually exclusive with `scheduleAt` (a repeatable cron pattern); if
       * both are set, `scheduleAt` wins. Used to park a delayed job (e.g. the
       * Sleep component's durable resume).
       */
      delayInMs?: number | undefined;
      /**
       * Total number of times BullMQ runs the job before marking it
       * failed (1 = no retries). Defaults to 3 for the Telemetry queue
       * (a job there fails when ClickHouse refused its rows, which stored
       * none of them, so its retry stores them once; what else a retry
       * may repeat is said in ProcessTelemetry) and 1 everywhere else,
       * preserving prior behavior.
       */
      attempts?: number | undefined;
      /**
       * Base delay in milliseconds for exponential backoff between
       * attempts (delay * 2^attempt). Only used when attempts > 1.
       */
      backoffDelayInMs?: number | undefined;
      /**
       * Skip the getJob()+remove() round trips that guard against
       * duplicate job ids. Safe (and two Redis calls cheaper per
       * enqueue) when the caller's job ids are globally unique, e.g.
       * the telemetry enqueue path which suffixes ids with a unix-nano
       * timestamp. Also what a caller wants when adding an id that is
       * still stored should do nothing: BullMQ then keeps the job it has
       * (AIInvestigationQueue sends a queued run again this way). A job
       * with `deduplication` skips it unless it asks for replaceExisting.
       */
      skipExistenceCheck?: boolean | undefined;
      /**
       * Remove a stored job with this id - done, failed or waiting -
       * before adding, even with `deduplication` set: for a caller that
       * adds an id again that may still be stored, and whose work must
       * then run again ("Read now" in the minute of a scheduled read).
       * Without it a deduplicated job is added in one round trip, with no
       * look for a stored job first (#12156): its deduplication id keeps
       * a second job from waiting already, and its id is nearly always a
       * fresh one, which nothing is stored under. An id that is still
       * stored is left to BullMQ, which keeps its job and adds nothing.
       * A job without `deduplication` replaces a stored one anyway, as
       * before. skipExistenceCheck wins over it.
       * QueueReplaceExistingGuard lists every caller that asks for it.
       */
      replaceExisting?: boolean | undefined;
      /**
       * BullMQ priority: 0 (the default) is the highest, and a worker
       * takes no job with a higher number while one with a lower number
       * is waiting.
       */
      priority?: number | undefined;
      /**
       * Remove the job as soon as it completes or fails, instead of
       * keeping it in the queue's recent history. An add with its id is
       * then a new job again the moment it is done.
       */
      removeWhenDone?: boolean | undefined;
      /**
       * Coalesce same-key jobs so they are never processed in parallel.
       * When set, BullMQ keeps at most one active + one waiting job per
       * `deduplication.id`. With keepLastIfActive, adds that arrive while
       * that job is ACTIVE collapse into the single job queued after it, and
       * the latest job data wins. Adds that arrive while it is still WAITING
       * (or delayed for a retry) are discarded: the waiting job runs with its
       * OLDER data. A caller that needs the newest data processed must keep
       * that data outside the job, as the incoming-request ingest path does
       * (TelemetryQueueService.addIncomingRequestIngestJob). Independent of
       * `jobId`, which stays unique.
       */
      deduplication?:
        | { id: string; keepLastIfActive?: boolean | undefined }
        | undefined;
      /**
       * Add the job only if no process added it under `key` within the last
       * `ms` (#12151), for a job queued once (not with scheduleAt). The
       * first process to ask adds it, after a SET NX PX of the key in the
       * queue's Valkey; the others add nothing and get the job's id and
       * name back. An add that fails lets the key go, so the next process
       * to ask adds the job. RunCron's run at startup uses it, so the pods of
       * a rollout queue a job's startup run once, not once each.
       */
      onceWithin?: { key: string; ms: number } | undefined;
      /**
       * Wait for the queue Valkey while it is away, as a schedule and a job
       * added inside a queue job do, where any other add is refused within
       * QueueUnavailable.addWaitsAtMostMs (#12923). onceWithin's add waits:
       * RunCron's run at startup waits for Valkey as its schedule does.
       */
      waitsForValkey?: boolean | undefined;
    },
  ): Promise<Job> {
    if (options?.onceWithin) {
      return await this.addJobOnceWithin(
        queueName,
        jobId,
        jobName,
        data,
        options.onceWithin,
        { ...options, onceWithin: undefined, waitsForValkey: true },
      );
    }

    const sanitizedJobId: string = this.sanitizeJobId(jobId.toString());
    const optionsObject: JobsOptions = this.buildJobOptions(
      queueName,
      sanitizedJobId,
      options,
    );

    const queue: BullQueue = await this.getQueueForAdd(queueName, {
      jobCount: 1,
      waitsForValkey: Boolean(options?.scheduleAt || options?.waitsForValkey),
    });

    let existingMatchingRepeatable: RepeatableJob | null = null;

    if (options && options.scheduleAt) {
      optionsObject.repeat = {
        pattern: options.scheduleAt,
        // keep repeatable job keyed by jobId so multiple workers do not register duplicates
        jobId: sanitizedJobId,
      };

      const isClaimed: boolean = this.isScheduleClaimedQueue(queueName);

      if (isClaimed) {
        /*
         * Claimed before the schedule is written, so no worker that has no
         * job by this name finds it unclaimed and retires it (see Schedule
         * claims).
         */
        await this.claimSchedulesOrLog(queueName, [jobName]);
        this.startScheduleClaimRefresh();
      }

      const repeatableJobs: RepeatableJob[] =
        await this.getRepeatableJobsCoalesced(queueName, queue);

      for (const repeatableJob of repeatableJobs) {
        if (repeatableJob.name !== jobName) {
          continue;
        }

        if (isClaimed) {
          /*
           * A claimed queue's job has one schedule. Remove stale patterns from
           * earlier releases and deduplicate extras, but when an existing
           * repeatable ALREADY matches name and pattern (with no explicit
           * repeatableKey override and empty payload), keep it in place rather
           * than deleting and re-adding every cron on every booting pod
           * (#11749).
           */
          const canKeepExisting: boolean =
            repeatableJob.pattern === options.scheduleAt &&
            !options.repeatableKey &&
            Object.keys(data).length === 0 &&
            existingMatchingRepeatable === null;

          if (canKeepExisting) {
            existingMatchingRepeatable = repeatableJob;
          } else {
            await queue.removeRepeatableByKey(repeatableJob.key);
          }
        } else if (repeatableJob.pattern === options.scheduleAt) {
          await queue.removeRepeatableByKey(repeatableJob.key);
        }
      }
    }

    // A deduplicated job looks for none, unless it asks to replace it (#12156).
    const replacesAStoredJob: boolean =
      !options?.skipExistenceCheck &&
      !options?.scheduleAt &&
      (Boolean(options?.replaceExisting) || !options?.deduplication?.id);

    try {
      if (replacesAStoredJob) {
        const job: Job | undefined = await queue.getJob(sanitizedJobId);

        if (job) {
          await job.remove();
        }
      }

      if (options?.repeatableKey) {
        // remove existing repeatable job
        await queue.removeRepeatableByKey(options?.repeatableKey);
      }
    } catch (err) {
      // Not queued either: refused if the queue Valkey went away (#12923).
      this.recordQueueEnqueueMetric(queueName, "error");
      throw QueueUnavailable.toRefusal(err);
    }

    /*
     * Store repeatable jobs for re-adding on reconnect, unless the queue's
     * owner puts its schedules back itself (setReconnectHandler).
     */
    if (options && options.scheduleAt && !this.reconnectHandlers[queueName]) {
      if (!this.repeatableJobs[queueName]) {
        this.repeatableJobs[queueName] = {};
      }
      this.repeatableJobs[queueName]![sanitizedJobId] = {
        jobName,
        data,
        options: optionsObject,
      };
    }

    if (existingMatchingRepeatable) {
      this.recordQueueEnqueueMetric(queueName, "deduplicated");
      return {
        id: existingMatchingRepeatable.id ?? sanitizedJobId,
        name: jobName,
        data,
        repeatJobKey: existingMatchingRepeatable.key,
      } as unknown as Job;
    }

    /*
     * A one-off job carries this span's context, so its own trace links back
     * to the request or job that enqueued it (QueueJobTraceContext). A
     * repeatable job does not: every run would link to whoever registered it.
     */
    const jobData: JSONObject =
      options && options.scheduleAt
        ? data
        : QueueJobTraceContext.addToJobData(data);

    try {
      const jobAdded: Job = await queue.add(jobName, jobData, optionsObject);
      this.recordQueueEnqueueMetric(queueName, "enqueued");
      return jobAdded;
    } catch (err) {
      this.recordQueueEnqueueMetric(queueName, "error");
      throw QueueUnavailable.toRefusal(err);
    }
  }

  /*
   * addJob's onceWithin: `queue:once:<queue>:<key>`, set if absent for the
   * window, decides which process adds the job. The value names the release
   * of the process that set it, as a schedule claim does.
   */
  private static async addJobOnceWithin(
    queueName: QueueName,
    jobId: string,
    jobName: string,
    data: JSONObject,
    onceWithin: { key: string; ms: number },
    addOptions: Parameters<(typeof Queue)["addJob"]>[4],
  ): Promise<Job> {
    const onceKey: string = `queue:once:${queueName}:${onceWithin.key}`;
    const client: Awaited<BullQueue["client"]> =
      await this.getQueue(queueName).client;

    const setResult: string | null = await client.set(
      onceKey,
      AppVersion,
      "PX",
      Math.max(1, Math.round(onceWithin.ms)),
      "NX",
    );

    if (setResult !== "OK") {
      this.recordQueueEnqueueMetric(queueName, "deduplicated");
      return {
        id: this.sanitizeJobId(jobId.toString()),
        name: jobName,
        data,
      } as unknown as Job;
    }

    try {
      return await this.addJob(queueName, jobId, jobName, data, addOptions);
    } catch (err) {
      await client.del(onceKey).catch((delError: unknown) => {
        logger.error(delError);
      });
      throw err;
    }
  }

  /*
   * Puts one schedule in place without reading the queue's whole repeat set
   * first, as addJob does for every schedule it adds: for an owner that read
   * the set once for all of its schedules (WorkflowScheduleReconciler) and so
   * knows which entries this one replaces. Each of `replaceKeys` - repeat
   * keys as getRepeatableJobs gives them - is removed first, with its pending
   * next run; then the schedule is added, keyed by its name, id and pattern,
   * as addJob keys it.
   *
   * Kept in no registry for reconnects: only a queue whose owner puts its
   * schedules back itself (setReconnectHandler) uses this.
   */
  @CaptureSpan()
  public static async putSchedule(
    queueName: QueueName,
    schedule: {
      jobId: string;
      jobName: string;
      data: JSONObject;
      scheduleAt: string;
      replaceKeys?: Array<string> | undefined;
    },
  ): Promise<Job> {
    const sanitizedJobId: string = this.sanitizeJobId(
      schedule.jobId.toString(),
    );

    const optionsObject: JobsOptions = this.buildJobOptions(
      queueName,
      sanitizedJobId,
    );

    optionsObject.repeat = {
      pattern: schedule.scheduleAt,
      // As addJob: one schedule per id, whichever process adds it.
      jobId: sanitizedJobId,
    };

    const queue: BullQueue = this.getQueue(queueName);

    for (const key of new Set<string>(schedule.replaceKeys || [])) {
      // Raw, never sanitized: see removeJob.
      await queue.removeRepeatableByKey(key);
    }

    try {
      const jobAdded: Job = await queue.add(
        schedule.jobName,
        schedule.data,
        optionsObject,
      );
      this.recordQueueEnqueueMetric(queueName, "enqueued");
      return jobAdded;
    } catch (err) {
      this.recordQueueEnqueueMetric(queueName, "error");
      throw err;
    }
  }

  /*
   * Enqueues a batch of one-off jobs in a single BullMQ Redis pipeline
   * (queue.addBulk), preserving deduplication and trace context propagation
   * while reducing N Redis round trips to one (#11922): one for each
   * MAX_JOBS_PER_BULK_ADD jobs, one after another (#12156). Like a
   * deduplicated addJob, it never looks for a stored job with a job's id:
   * BullMQ keeps a job that is still stored, and adds nothing for it.
   */
  @CaptureSpan()
  public static async addJobs(
    queueName: QueueName,
    jobs: Array<QueueBulkJobInput>,
  ): Promise<Array<Job>> {
    if (jobs.length === 0) {
      return [];
    }

    const queue: BullQueue = await this.getQueueForAdd(queueName, {
      jobCount: jobs.length,
      waitsForValkey: false,
    });

    const bulkEntries: Array<{
      name: string;
      data: JSONObject;
      opts: JobsOptions;
    }> = jobs.map((job: QueueBulkJobInput) => {
      const sanitizedJobId: string = this.sanitizeJobId(job.jobId.toString());
      const optionsObject: JobsOptions = this.buildJobOptions(
        queueName,
        sanitizedJobId,
        job.options,
      );

      return {
        name: job.jobName,
        data: QueueJobTraceContext.addToJobData(job.data),
        opts: optionsObject,
      };
    });

    const addedJobs: Array<Job> = [];

    for (
      let start: number = 0;
      start < bulkEntries.length;
      start += MAX_JOBS_PER_BULK_ADD
    ) {
      try {
        const added: Array<Job> = await queue.addBulk(
          bulkEntries.slice(start, start + MAX_JOBS_PER_BULK_ADD),
        );
        this.recordQueueEnqueueMetric(queueName, "enqueued", added.length);
        addedJobs.push(...added);
      } catch (err) {
        // Counted as not queued: this pipeline's jobs, and every one after it.
        this.recordQueueEnqueueMetric(
          queueName,
          "error",
          bulkEntries.length - start,
        );
        throw QueueUnavailable.toRefusal(err);
      }
    }

    return addedJobs;
  }

  private static recordQueueEnqueueMetric(
    queueName: QueueName,
    outcome: "enqueued" | "deduplicated" | "error",
    count: number = 1,
  ): void {
    try {
      if (
        typeof Telemetry.isMetricsEnabled === "function" &&
        Telemetry.isMetricsEnabled() &&
        typeof AppMetrics.getQueueEnqueueCounter === "function"
      ) {
        AppMetrics.getQueueEnqueueCounter().add(count, {
          "messaging.system": "bullmq",
          "messaging.destination.name": queueName,
          outcome,
        });
      }
    } catch {
      // Metrics must never disrupt job enqueuing.
    }
  }

  private static registerQueueSizeMetric(): void {
    if (this.queueSizeMetricRegistered) {
      return;
    }

    if (!Telemetry.isMetricsRegistrationEnabled()) {
      return;
    }

    try {
      Telemetry.getObservableGauge({
        name: "queue.size",
        description:
          "Number of BullMQ jobs in each queue, partitioned by job state.",
        unit: "1",
        callback: async (
          result: ObservableResult<Attributes>,
        ): Promise<void> => {
          await Promise.all(
            Object.keys(this.queueDict).map(
              async (queueName: string): Promise<void> => {
                try {
                  /*
                   * Use unspanned readQueueStats() here so periodic metric
                   * scrapes do not generate orphan root traces per queue.
                   */
                  const stats: QueueStats = await this.readQueueStats(
                    queueName as QueueName,
                  );

                  const baseAttrs: Attributes = {
                    "messaging.system": "bullmq",
                    "messaging.destination.name": queueName,
                  };

                  result.observe(stats.waiting, {
                    ...baseAttrs,
                    state: "waiting",
                  });
                  result.observe(stats.active, {
                    ...baseAttrs,
                    state: "active",
                  });
                  result.observe(stats.delayed, {
                    ...baseAttrs,
                    state: "delayed",
                  });
                  result.observe(stats.scheduled, {
                    ...baseAttrs,
                    state: "scheduled",
                  });
                  result.observe(stats.failed, {
                    ...baseAttrs,
                    state: "failed",
                  });
                } catch (err) {
                  // Don't let one queue's stat failure break others.
                  logger.debug("Failed to read queue stats");
                  logger.debug(err);
                }
              },
            ),
          );
        },
      });

      this.queueSizeMetricRegistered = true;
    } catch (err) {
      logger.error("Failed to register queue.size metric");
      logger.error(err);
    }
  }

  private static normalizeFailedReason(reason: string | undefined): string {
    if (typeof reason !== "string") {
      return "No reason provided";
    }

    const normalized: string = reason.trim().toLowerCase();
    if (
      normalized.length === 0 ||
      normalized === "null" ||
      normalized === "undefined"
    ) {
      return "No reason provided";
    }

    return reason;
  }

  @CaptureSpan()
  public static async getQueueSize(queueName: QueueName): Promise<number> {
    const queue: BullQueue = this.getQueue(queueName);

    if (typeof queue.getJobCounts === "function") {
      const counts: Record<string, number> = await queue.getJobCounts(
        "waiting",
        "prioritized",
        "active",
        "delayed",
      );

      return (
        (counts["waiting"] || 0) +
        (counts["prioritized"] || 0) +
        (counts["active"] || 0) +
        (counts["delayed"] || 0)
      );
    }

    // Jobs waiting with a priority are waiting too (getPrioritizedJobCount).
    const [waitingCount, prioritizedCount, activeCount, delayedCount]: [
      number,
      number,
      number,
      number,
    ] = await Promise.all([
      queue.getWaitingCount(),
      this.getPrioritizedJobCount(queue),
      queue.getActiveCount(),
      queue.getDelayedCount(),
    ]);

    return waitingCount + prioritizedCount + activeCount + delayedCount;
  }

  /*
   * How many job schedulers (BullMQ's repeatable/cron registrations) this
   * queue holds. This is a ZCARD of the repeat zset, so it is O(1) and safe
   * to call on every scrape of the scaling metric — unlike getJobSchedulers(),
   * which pages the whole set.
   *
   * Guarded because the count is only ever used to *correct* the backlog
   * number: a BullMQ build without this method (it is newer than the
   * repeatable API it replaces) must degrade to the uncorrected
   * waiting + delayed sum rather than throw and take the whole scaling
   * metric offline with it.
   */
  private static async getJobSchedulerCount(queue: BullQueue): Promise<number> {
    if (typeof queue.getJobSchedulersCount !== "function") {
      return 0;
    }

    return (await queue.getJobSchedulersCount()) || 0;
  }

  /*
   * How many jobs wait with a priority. BullMQ keeps them in a set of their
   * own, which getWaitingCount() does not count, but they are waiting work
   * all the same. The AIInvestigation queue adds such jobs (its background
   * runs), and the Telemetry queue does for its bulk telemetry, which waits
   * behind the monitoring work (TelemetryQueueService); every other queue
   * has none. Guarded like the scheduler count, so a client without it
   * reads 0 instead of taking the whole scaling metric offline.
   */
  private static async getPrioritizedJobCount(
    queue: BullQueue,
  ): Promise<number> {
    if (typeof queue.getPrioritizedCount !== "function") {
      return 0;
    }

    return (await queue.getPrioritizedCount()) || 0;
  }

  /*
   * Backlog = jobs still waiting for a worker, for autoscaling signals.
   *
   * ACTIVE jobs are deliberately excluded: they are already being served, so
   * to a scaler they are capacity, not demand. Telemetry jobs in particular
   * sit in the active state for the fan-in writer's full flush window (up to
   * TELEMETRY_FANIN_MAX_WAIT_MS) while awaiting their ClickHouse ack, so a
   * fleet scaled on an active-inclusive count converges on pod count =
   * job rate x ack latency — every new pod just parks more jobs without
   * shortening the flush window. Scaling on waiting + delayed only breaks
   * that feedback loop. getQueueSize above keeps the active-inclusive sum for
   * ingest backpressure checks, where in-flight work genuinely counts against
   * capacity.
   *
   * The job SCHEDULERS are then subtracted back off — but ONLY from the
   * delayed side, which is the whole subtlety here. Every RunCron()
   * registration parks exactly one entry in the DELAYED set: the placeholder
   * holding its next fire time. That placeholder is not work anybody can
   * drain, and getDelayedCount() counts it. Left in, the placeholders put a
   * hard floor under the metric equal to the number of registered crons (127
   * on the Worker queue today), which sits above every sensible scale-down
   * target, so the fleet could never scale in no matter how idle it was.
   *
   * The subtraction is deliberately NOT `max(0, waiting + delayed - n)`,
   * because a scheduler entry stops being a parked placeholder the moment it
   * comes due. BullMQ's promoteDelayedJobs ZREMs the placeholder out of
   * `delayed` and LPUSHes it onto `wait`, and the SUCCESSOR placeholder is
   * not created until a worker actually moves that job to active
   * (Worker.nextJobFromJobData -> upsertJobScheduler). So for the whole
   * promotion window there are k due cron jobs sitting in `waiting` with
   * delayed = n - k, while the repeat zset — and therefore the scheduler
   * count — still reads n.
   *
   * Those k jobs are real, drainable demand: they are queued work waiting for
   * a worker. Subtracting the full scheduler count off the combined sum would
   * cancel them out exactly, so the metric would read 0. That is not a
   * rounding error, it is the dangerous direction: at the top of a minute a
   * large batch of EVERY_MINUTE crons is promoted at once, and an idle-looking
   * zero would tell KEDA to scale in precisely when the work arrived.
   * Discounting the placeholders only where they actually live — the delayed
   * set — leaves `waiting` untouched and reports that burst at face value.
   *
   * When delayed >= schedulerCount (the steady state, every placeholder
   * parked) the two forms agree exactly, so this costs nothing in the common
   * case.
   *
   * The inner Math.max(0, ...) clamp still matters: the three counts are read
   * concurrently and are not a consistent snapshot, so delayed can be read
   * mid-promotion and come back below the scheduler count. Without the clamp
   * that shortfall would be subtracted out of `waiting`, re-introducing the
   * masking this form exists to avoid, and could drive the gauge negative —
   * which KEDA reads as a garbage value.
   */
  @CaptureSpan()
  public static async getQueueBacklogSize(
    queueName: QueueName,
    options?: {
      /*
       * Leave out the jobs waiting with a priority: the Telemetry queue's
       * bulk telemetry, which the autoscaler must not scale on while
       * ClickHouse is refusing its inserts (TelemetryInsertBackpressure).
       */
      withoutPrioritized?: boolean | undefined;
    },
  ): Promise<number> {
    const queue: BullQueue = this.getQueue(queueName);
    const [waitingCount, prioritizedCount, delayedCount, schedulerCount]: [
      number,
      number,
      number,
      number,
    ] = await Promise.all([
      queue.getWaitingCount(),
      // Jobs waiting with a priority are backlog too (getPrioritizedJobCount).
      options?.withoutPrioritized
        ? Promise.resolve(0)
        : this.getPrioritizedJobCount(queue),
      queue.getDelayedCount(),
      this.getJobSchedulerCount(queue),
    ]);

    return (
      waitingCount +
      prioritizedCount +
      Math.max(0, delayedCount - schedulerCount)
    );
  }

  @CaptureSpan()
  public static async getQueueStats(queueName: QueueName): Promise<QueueStats> {
    return this.readQueueStats(queueName);
  }

  private static async readQueueStats(
    queueName: QueueName,
  ): Promise<QueueStats> {
    const queue: BullQueue = this.getQueue(queueName);

    if (typeof queue.getJobCounts === "function") {
      const [counts, repeatableCount]: [Record<string, number>, number] =
        await Promise.all([
          queue.getJobCounts(
            "waiting",
            "prioritized",
            "active",
            "completed",
            "failed",
            "delayed",
          ),
          this.getJobSchedulerCount(queue),
        ]);

      const waitingCount: number =
        (counts["waiting"] || 0) + (counts["prioritized"] || 0);
      const activeCount: number = counts["active"] || 0;
      const completedCount: number = counts["completed"] || 0;
      const failedCount: number = counts["failed"] || 0;
      const rawDelayedCount: number = counts["delayed"] || 0;
      const {
        delayed: delayedCount,
        scheduled: scheduledCount,
      }: {
        delayed: number;
        scheduled: number;
      } = splitDelayedAndScheduledCounts(rawDelayedCount, repeatableCount);

      return {
        waiting: waitingCount,
        active: activeCount,
        completed: completedCount,
        failed: failedCount,
        delayed: delayedCount,
        scheduled: scheduledCount,
        repeatable: scheduledCount,
        total:
          waitingCount +
          activeCount +
          completedCount +
          failedCount +
          rawDelayedCount,
      };
    }

    // Jobs waiting with a priority are waiting too (getPrioritizedJobCount).
    const [
      rawWaitingCount,
      prioritizedCount,
      activeCount,
      completedCount,
      failedCount,
      rawDelayedCount,
      repeatableCount,
    ]: [number, number, number, number, number, number, number] =
      await Promise.all([
        queue.getWaitingCount(),
        this.getPrioritizedJobCount(queue),
        queue.getActiveCount(),
        queue.getCompletedCount(),
        queue.getFailedCount(),
        queue.getDelayedCount(),
        this.getJobSchedulerCount(queue),
      ]);
    const waitingCount: number = rawWaitingCount + prioritizedCount;
    const {
      delayed: delayedCount,
      scheduled: scheduledCount,
    }: {
      delayed: number;
      scheduled: number;
    } = splitDelayedAndScheduledCounts(rawDelayedCount, repeatableCount);

    return {
      waiting: waitingCount,
      active: activeCount,
      completed: completedCount,
      failed: failedCount,
      delayed: delayedCount,
      scheduled: scheduledCount,
      repeatable: scheduledCount,
      total:
        waitingCount +
        activeCount +
        completedCount +
        failedCount +
        rawDelayedCount,
    };
  }

  /**
   * A queue's failed jobs, the FULL job for deep debugging: the job
   * body (data), its options, return value, progress, all the timing/attempt
   * metadata, and the per-job log lines BullMQ keeps (job.log()/getJobLogs).
   * Used by the master-admin health dashboard / support bundle. The caller is
   * responsible for redacting / size-capping before exposing this, since the
   * job body can contain customer data.
   */
  @CaptureSpan()
  public static async getFailedJobsWithDetails(
    queueName: QueueName,
    options?: {
      start?: number;
      end?: number;
    },
  ): Promise<
    Array<{
      id: string;
      name: string;
      data: JSONObject;
      opts: JSONObject;
      returnValue: unknown;
      progress: number | Record<string, unknown> | null;
      failedReason: string;
      stackTrace: Array<string>;
      logs: Array<string>;
      attemptsMade: number;
      attemptsStarted: number | null;
      stalledCounter: number | null;
      priority: number | null;
      delay: number | null;
      createdAt: Date | null;
      processedOn: Date | null;
      finishedOn: Date | null;
      queueQualifiedName: string | null;
      repeatJobKey: string | null;
      deduplicationId: string | null;
      processedBy: string | null;
      parentKey: string | null;
    }>
  > {
    const queue: BullQueue = this.getQueue(queueName);
    const start: number = options?.start || 0;
    const end: number = options?.end ?? 100;
    const failed: Job[] = await queue.getFailed(start, end);

    const results: Array<{
      id: string;
      name: string;
      data: JSONObject;
      opts: JSONObject;
      returnValue: unknown;
      progress: number | Record<string, unknown> | null;
      failedReason: string;
      stackTrace: Array<string>;
      logs: Array<string>;
      attemptsMade: number;
      attemptsStarted: number | null;
      stalledCounter: number | null;
      priority: number | null;
      delay: number | null;
      createdAt: Date | null;
      processedOn: Date | null;
      finishedOn: Date | null;
      queueQualifiedName: string | null;
      repeatJobKey: string | null;
      deduplicationId: string | null;
      processedBy: string | null;
      parentKey: string | null;
    }> = [];

    for (const job of failed) {
      // Per-job log lines are best-effort — older jobs may have none.
      let logs: Array<string> = [];

      try {
        if (job.id) {
          const jobLogs: { logs: string[]; count: number } =
            await queue.getJobLogs(job.id, 0, -1);
          logs = jobLogs?.logs || [];
        }
      } catch (err) {
        logger.debug(`Failed to read logs for job ${job.id} on ${queueName}`);
        logger.debug(err);
      }

      results.push({
        id: job.id || "unknown",
        name: job.name || "unknown",
        data: (job.data as JSONObject) || {},
        opts: (job.opts as unknown as JSONObject) || {},
        returnValue: job.returnvalue ?? null,
        progress: (job.progress as number | Record<string, unknown>) ?? null,
        failedReason: Queue.normalizeFailedReason(job.failedReason),
        stackTrace: job.stacktrace || [],
        logs: logs,
        attemptsMade: job.attemptsMade || 0,
        attemptsStarted:
          typeof job.attemptsStarted === "number" ? job.attemptsStarted : null,
        stalledCounter:
          typeof job.stalledCounter === "number" ? job.stalledCounter : null,
        priority: typeof job.priority === "number" ? job.priority : null,
        delay: typeof job.delay === "number" ? job.delay : null,
        createdAt:
          typeof job.timestamp === "number" ? new Date(job.timestamp) : null,
        processedOn:
          typeof job.processedOn === "number"
            ? new Date(job.processedOn)
            : null,
        finishedOn:
          typeof job.finishedOn === "number" ? new Date(job.finishedOn) : null,
        queueQualifiedName: job.queueQualifiedName || null,
        repeatJobKey: job.repeatJobKey || null,
        deduplicationId: job.deduplicationId || null,
        processedBy: job.processedBy || null,
        parentKey: job.parentKey || null,
      });
    }

    return results;
  }
}
