import Queue, { QueueName } from "../../Infrastructure/Queue";
import { ClientType } from "../../Infrastructure/Redis";
import AuditLogService from "../../Services/AuditLogService";
import RunbookExecutionService from "../../Services/RunbookExecutionService";
import QueryHelper from "../../Types/Database/QueryHelper";
import JobDeadline from "../JobDeadline";
import logger, { LogAttributes } from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import OwnChangeRecorder from "../Telemetry/ChangeDetection/OwnChangeRecorder";
import { getRunbookExecutionDeduplicationId } from "./RunbookExecutionJob";
import RunbookExecution from "../../../Models/DatabaseModels/RunbookExecution";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../../Types/Date";
import PartialEntity from "../../../Types/Database/PartialEntity";
import ObjectID from "../../../Types/ObjectID";
import RunbookExecutionStatus from "../../../Types/Runbook/RunbookExecutionStatus";
import { Queue as BullQueue } from "bullmq";

/*
 * A RUNBOOK RUN WHOSE QUEUE JOB WAS LOST IS QUEUED AGAIN (#12934).
 *
 * A run is saved Scheduled, and then its job is added to the Runbook queue
 * (RunbookStarter, QueueRunbook). The job can be lost before a worker takes
 * it: Valkey restarts, and by default keeps nothing on disk; or the job
 * fails before the run is marked Running, and a runbook job is tried once.
 * Nothing then picked the run up. Runbook:TimeoutStuckExecutions leaves
 * Scheduled runs alone, as a healthy backlog may wait long, and a Scheduled
 * run counts as a run still going (RunbookScheduler.hasActiveRun): its
 * runbook's schedule skipped every time after it, for good, and said so only
 * at info.
 *
 * The run's row is the durable record, as an AI run's is
 * (InvestigationQueue). Runbook:RequeueLostScheduledRuns, every five
 * minutes, reads the runs Scheduled for RUNBOOK_LOST_RUN_GRACE_IN_MS or
 * more, the one waiting longest first, by the index of the Scheduled ones,
 * and looks each one's job up by the execution's deduplication id
 * (RunbookExecutionJob):
 *
 *   - its job is still in the queue, waiting however long or running: the
 *     run is left as it is, never queued again nor failed;
 *   - its job is gone: the run is queued again, as it was the first time,
 *     and keeps how many times and when (requeueCount, lastRequeuedAt). Its
 *     page says so, so the project sees why it started late;
 *   - its job is gone after it was queued again RUNBOOK_LOST_RUN_MAX_REQUEUES
 *     times, or it has been Scheduled for RUNBOOK_LOST_RUN_MAX_WAIT_IN_MS:
 *     the run is failed, with why. That ends it, and its runbook's schedule
 *     runs again at its next time.
 *
 * "Scheduled since" is the run's last write (updatedAt): its start, or the
 * resume that queued it again after a person acted. This pass's own writes
 * leave it as it is. Each write is held to the run still Scheduled - and a
 * requeue to the count it read - so a run a worker took, or someone
 * cancelled, meanwhile is left to them.
 */

// How long a run is Scheduled before its job is looked for: one just queued or resumed is left alone.
export const RUNBOOK_LOST_RUN_GRACE_IN_MS: number = 5 * 60 * 1000;

// How many times a run whose job was lost is queued again. Lost once more, it is failed.
export const RUNBOOK_LOST_RUN_MAX_REQUEUES: number = 3;

// How long a run may have been Scheduled and still be queued again when its job is lost.
export const RUNBOOK_LOST_RUN_MAX_WAIT_IN_MS: number = 24 * 60 * 60 * 1000;

const HOUR_IN_MS: number = 60 * 60 * 1000;

/*
 * The runs one read takes, and the reads one pass makes at most. A backlog
 * of runs still queued is read past, a read at a time, so it does not hide
 * the lost runs behind it, up to this many runs a pass.
 */
export const RUNBOOK_LOST_RUN_READ_SIZE: number = 100;
export const RUNBOOK_LOST_RUN_READS_PER_PASS: number = 10;

// The failure reasons a run's page shows, with the run's other failures.
export const RUNBOOK_RUN_LOST_AGAIN_REASON: string = `Queued, but no worker took this run: its job in OneUptime's queue was lost ${
  RUNBOOK_LOST_RUN_MAX_REQUEUES + 1
} times, for example because the queue's server (Valkey) restarted without keeping its data, and OneUptime stopped queuing it again. Run the runbook again.`;

export const RUNBOOK_RUN_LOST_TOO_LONG_REASON: string = `Queued, but no worker took this run within ${
  RUNBOOK_LOST_RUN_MAX_WAIT_IN_MS / HOUR_IN_MS
} hours: its job in OneUptime's queue was lost, for example because the queue's server (Valkey) restarted without keeping its data. Run the runbook again.`;

/*
 * The states of a job still in the queue: waiting its turn, or its time, or
 * run by a worker. Any other - completed, failed, or none - is a job gone.
 */
const STILL_QUEUED_JOB_STATES: ReadonlySet<string> = new Set<string>([
  "waiting",
  "prioritized",
  "delayed",
  "active",
  "waiting-children",
]);

// Takes a deduplication key away only while it still names the job read.
const REMOVE_KEY_OF_GONE_JOB_SCRIPT: string = `if redis.call("GET", KEYS[1]) == ARGV[1] then return redis.call("DEL", KEYS[1]) end return 0`;

export enum RunbookLostRunOutcome {
  // Its job is still in the queue: left as it is.
  StillQueued = "StillQueued",
  // Its job was gone: queued again.
  Requeued = "Requeued",
  // Its job was gone too often, or too long after it was queued: failed.
  Failed = "Failed",
  // It left Scheduled while this looked: left to whatever moved it.
  MovedOn = "MovedOn",
}

export interface RunbookLostRunsSummary {
  // The Scheduled runs whose job was looked for.
  checked: number;
  stillQueued: number;
  requeued: number;
  failed: number;
  movedOn: number;
  // The runs this could not look at or act on, each looked at again next pass.
  errors: number;
  // The first of their errors.
  firstError: unknown;
  // Whether the pass stopped at its deadline with runs left to look at.
  isCutShort: boolean;
}

// The fields of a run this reads.
const RUN_SELECT: {
  _id: true;
  projectId: true;
  runbookId: true;
  runbookNameSnapshot: true;
  requeueCount: true;
  updatedAt: true;
} = {
  _id: true,
  projectId: true,
  runbookId: true,
  runbookNameSnapshot: true,
  requeueCount: true,
  updatedAt: true,
};

export default class RunbookLostRuns {
  /*
   * One pass: every run Scheduled for the grace period or more, the one
   * waiting longest first, queued again or failed when its job is gone.
   * A run it cannot look at or act on is counted in `errors`, logged, and
   * looked at again on the next pass.
   */
  @CaptureSpan()
  public static async requeueOrFailLostRuns(data: {
    // Queues the run's job as every run is queued (QueueRunbook.addExecutionToQueue).
    enqueue: (runbookExecutionId: ObjectID) => Promise<void>;
    deadline?: JobDeadline | undefined;
    now?: Date | undefined;
  }): Promise<RunbookLostRunsSummary> {
    const now: Date = data.now || OneUptimeDate.getCurrentDate();
    const deadline: JobDeadline = data.deadline || JobDeadline.none();
    const summary: RunbookLostRunsSummary = {
      checked: 0,
      stillQueued: 0,
      requeued: 0,
      failed: 0,
      movedOn: 0,
      errors: 0,
      firstError: undefined,
      isCutShort: false,
    };

    /*
     * The runs this pass left Scheduled, which the next read reads past. A
     * run it failed, or that moved on, has left the runs read, so it is not
     * counted.
     */
    let leftScheduled: number = 0;

    for (let read: number = 0; read < RUNBOOK_LOST_RUN_READS_PER_PASS; read++) {
      if (deadline.hasPassed()) {
        summary.isCutShort = true;
        break;
      }

      const runs: Array<RunbookExecution> =
        await RunbookExecutionService.findBy({
          query: {
            status: RunbookExecutionStatus.Scheduled,
            updatedAt: QueryHelper.lessThan(
              new Date(now.getTime() - RUNBOOK_LOST_RUN_GRACE_IN_MS),
            ),
          },
          select: RUN_SELECT,
          sort: { updatedAt: SortOrder.Ascending },
          limit: RUNBOOK_LOST_RUN_READ_SIZE,
          skip: leftScheduled,
          props: { isRoot: true },
        });

      for (const run of runs) {
        if (deadline.hasPassed()) {
          summary.isCutShort = true;
          break;
        }

        summary.checked++;

        try {
          const outcome: RunbookLostRunOutcome =
            await RunbookLostRuns.requeueOrFailRun({
              run: run,
              now: now,
              enqueue: data.enqueue,
            });

          if (outcome === RunbookLostRunOutcome.StillQueued) {
            summary.stillQueued++;
            leftScheduled++;
          } else if (outcome === RunbookLostRunOutcome.Requeued) {
            summary.requeued++;
            leftScheduled++;
          } else if (outcome === RunbookLostRunOutcome.Failed) {
            summary.failed++;
          } else {
            summary.movedOn++;
          }
        } catch (error) {
          if (summary.errors === 0) {
            summary.firstError = error;
          }

          summary.errors++;
          leftScheduled++;

          logger.error(
            `Runbook:RequeueLostScheduledRuns: could not look for the queue job of runbook execution ${run.id?.toString()}, or act on it; the next pass looks again.`,
            RunbookLostRuns.getLogAttributes(run),
          );
          logger.error(error);
        }
      }

      if (summary.isCutShort || runs.length < RUNBOOK_LOST_RUN_READ_SIZE) {
        break;
      }
    }

    return summary;
  }

  /*
   * One Scheduled run: left as it is while its job is in the queue, and
   * otherwise queued again, or failed once it was lost too often or too
   * long after it was queued.
   */
  @CaptureSpan()
  public static async requeueOrFailRun(data: {
    run: RunbookExecution;
    now: Date;
    enqueue: (runbookExecutionId: ObjectID) => Promise<void>;
  }): Promise<RunbookLostRunOutcome> {
    const runbookExecutionId: ObjectID = new ObjectID(data.run._id!.toString());

    if (await RunbookLostRuns.isJobInQueue(runbookExecutionId)) {
      return RunbookLostRunOutcome.StillQueued;
    }

    const requeueCount: number = data.run.requeueCount || 0;
    const scheduledSince: Date = data.run.updatedAt
      ? new Date(data.run.updatedAt)
      : data.now;
    const hasWaitedTooLong: boolean =
      data.now.getTime() - scheduledSince.getTime() >
      RUNBOOK_LOST_RUN_MAX_WAIT_IN_MS;

    if (requeueCount >= RUNBOOK_LOST_RUN_MAX_REQUEUES || hasWaitedTooLong) {
      const failureReason: string =
        requeueCount >= RUNBOOK_LOST_RUN_MAX_REQUEUES
          ? RUNBOOK_RUN_LOST_AGAIN_REASON
          : RUNBOOK_RUN_LOST_TOO_LONG_REASON;

      const isFailed: boolean =
        await RunbookExecutionService.compareAndSetColumnsByIdWithoutHooks({
          id: runbookExecutionId,
          data: {
            status: RunbookExecutionStatus.Failed,
            completedAt: data.now,
            failureReason: failureReason,
          } as PartialEntity<RunbookExecution>,
          expectedData: {
            status: RunbookExecutionStatus.Scheduled,
          } as PartialEntity<RunbookExecution>,
        });

      if (!isFailed) {
        return RunbookLostRunOutcome.MovedOn;
      }

      // As every write that ends a run does (RunbookExecutionService.onUpdateSuccess).
      OwnChangeRecorder.recordRunbookExecutions([runbookExecutionId]);

      /*
       * In the audit log as OneUptime's, as a run Runbook:TimeoutStuckExecutions
       * fails is: the write went round the hooks that record it.
       */
      const before: RunbookExecution = new RunbookExecution(runbookExecutionId);

      if (data.run.projectId) {
        before.projectId = data.run.projectId;
      }

      if (data.run.runbookId) {
        before.runbookId = data.run.runbookId;
      }

      if (data.run.runbookNameSnapshot) {
        before.runbookNameSnapshot = data.run.runbookNameSnapshot;
      }

      before.status = RunbookExecutionStatus.Scheduled;

      await AuditLogService.recordUpdate({
        model: new RunbookExecution(),
        before: before,
        updatedFields: {
          status: RunbookExecutionStatus.Failed,
          completedAt: data.now,
          failureReason: failureReason,
        },
        itemId: runbookExecutionId,
        props: { isRoot: true, tenantId: data.run.projectId },
      });

      logger.warn(
        `Runbook:RequeueLostScheduledRuns: failed runbook execution ${runbookExecutionId.toString()} ("${data.run.runbookNameSnapshot || ""}"): its job in the Runbook queue was lost, after it was queued again ${requeueCount} times and ${Math.round(
          (data.now.getTime() - scheduledSince.getTime()) / 60_000,
        )} minutes after it was queued.`,
        RunbookLostRuns.getLogAttributes(data.run),
      );

      return RunbookLostRunOutcome.Failed;
    }

    /*
     * The count first, held to the run still Scheduled with the count read:
     * a run a worker took, or someone cancelled, since it was read is not
     * queued again. Its updatedAt is left as it is: the run's wait is
     * counted from it.
     */
    const isCounted: boolean =
      await RunbookExecutionService.compareAndSetColumnsByIdWithoutHooks({
        id: runbookExecutionId,
        data: {
          requeueCount: requeueCount + 1,
          lastRequeuedAt: data.now,
        } as PartialEntity<RunbookExecution>,
        expectedData: {
          status: RunbookExecutionStatus.Scheduled,
          requeueCount: requeueCount,
        } as PartialEntity<RunbookExecution>,
        skipUpdateDateColumn: true,
      });

    if (!isCounted) {
      return RunbookLostRunOutcome.MovedOn;
    }

    await data.enqueue(runbookExecutionId);

    logger.warn(
      `Runbook:RequeueLostScheduledRuns: queued runbook execution ${runbookExecutionId.toString()} ("${data.run.runbookNameSnapshot || ""}") again: it was Scheduled, and its job in the Runbook queue was lost before a worker took it (${requeueCount + 1} of ${RUNBOOK_LOST_RUN_MAX_REQUEUES} times).`,
      RunbookLostRuns.getLogAttributes(data.run),
    );

    return RunbookLostRunOutcome.Requeued;
  }

  /*
   * Whether the execution's job is still in the Runbook queue: the job its
   * deduplication id names, waiting or running. Every job of an execution
   * carries it (RunbookExecutionJob), and BullMQ takes the id away when the
   * job ends - so a Valkey that kept nothing has none.
   */
  @CaptureSpan()
  public static async isJobInQueue(
    runbookExecutionId: ObjectID,
  ): Promise<boolean> {
    const queue: BullQueue = Queue.getQueue(QueueName.Runbook);
    const deduplicationId: string = getRunbookExecutionDeduplicationId(
      runbookExecutionId.toString(),
    );
    const jobId: string | null =
      await queue.getDeduplicationJobId(deduplicationId);

    if (!jobId) {
      return false;
    }

    if (STILL_QUEUED_JOB_STATES.has(await queue.getJobState(jobId))) {
      return true;
    }

    /*
     * The id names a job that is gone: BullMQ adds no job of the execution
     * while its id names another, so the run could never be queued again.
     * Taken away, only while it still names that job, so a job queued
     * meanwhile keeps its own.
     */
    const client: ClientType = (await queue.client) as unknown as ClientType;

    await client.eval(
      REMOVE_KEY_OF_GONE_JOB_SCRIPT,
      1,
      `${queue.toKey("de")}:${deduplicationId}`,
      jobId,
    );

    return false;
  }

  private static getLogAttributes(run: RunbookExecution): LogAttributes {
    return {
      projectId: run.projectId?.toString(),
      runbookId: run.runbookId?.toString(),
      runbookExecutionId: run._id?.toString(),
    } as LogAttributes;
  }
}
