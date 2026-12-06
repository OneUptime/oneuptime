import Queue, { QueueName } from "./Queue";
import { ClientType } from "./Redis";
import logger from "../Utils/Logger";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import QueueJobFailuresHealthUtil from "../../Types/InstallationHealth/QueueJobFailuresHealth";
import { Queue as BullQueue, Job } from "bullmq";

/*
 * RETRY OR DISCARD A QUEUE'S FAILED JOBS, FROM ONEUPTIME HEALTH (#12933).
 *
 * A job that failed for good stays in its queue's failed set, up to the
 * queue's count (Queue.getFinishedJobRetention). Bull Board was the only
 * place to retry one: off by default, and guarded by nothing but the
 * secret in its URL. Now a master admin retries or discards them on
 * OneUptime Health (App/API/AdminHealthFailedJobs), every queue's or those
 * of one job, by the name its failures are counted under
 * (QueueJobFailuresHealthUtil.getJobGroupName, so "Workflow:<id>" is one
 * job):
 *
 *   - retry: each job runs once more, now. It goes back to the queue's
 *     waiting jobs with its failure cleared; its tries are not given back,
 *     so a job that fails again is kept again, as it failed.
 *   - discard: each job is removed, with its data.
 *
 * Only the failed jobs the queue held when asked: a job that fails while
 * they run is left for the next time. Each reads the ids of the failed jobs
 * and their names - never their data - a thousand to a round trip. When
 * every failed job is chosen - the queue's, or those of the one job that
 * fills it, as the audit log's queue, which keeps up to 10,000 - one BullMQ
 * command moves or removes them, a thousand at a time. Otherwise one job at
 * a time, from a queue that keeps at most a few hundred.
 */

// A failed job the queue keeps: its id, its name, and when it failed (epoch ms).
export interface KeptFailedJob {
  id: string;
  name: string;
  failedAt: number;
}

// Ids read, and jobs retried or removed, at a time.
const BATCH_SIZE: number = 1000;

// The failed jobs of one job (its group name), or every one when no job is named.
const choose: (
  kept: ReadonlyArray<KeptFailedJob>,
  jobName: string | null | undefined,
) => Array<KeptFailedJob> = (
  kept: ReadonlyArray<KeptFailedJob>,
  jobName: string | null | undefined,
): Array<KeptFailedJob> => {
  if (!jobName) {
    return [...kept];
  }

  return kept.filter((job: KeptFailedJob): boolean => {
    return QueueJobFailuresHealthUtil.getJobGroupName(job.name) === jobName;
  });
};

// When the last of `jobs` failed.
const latestOf: (jobs: ReadonlyArray<KeptFailedJob>) => number = (
  jobs: ReadonlyArray<KeptFailedJob>,
): number => {
  return jobs.reduce((latest: number, job: KeptFailedJob): number => {
    return Math.max(latest, job.failedAt);
  }, 0);
};

const throwIfAnyCommandFailed: (
  results: Array<[Error | null, unknown]> | null,
) => Array<[Error | null, unknown]> = (
  results: Array<[Error | null, unknown]> | null,
): Array<[Error | null, unknown]> => {
  if (!results) {
    throw new Error("Valkey did not run the commands.");
  }

  for (const [error] of results) {
    if (error) {
      throw error;
    }
  }

  return results;
};

export default class QueueFailedJobs {
  /*
   * The failed jobs `queueName` keeps, the earliest failure first: ids and
   * names only. A job removed while they are read is left out.
   */
  @CaptureSpan()
  public static async readKept(
    queueName: QueueName,
  ): Promise<Array<KeptFailedJob>> {
    const queue: BullQueue = Queue.getQueue(queueName);
    const client: ClientType = (await queue.client) as unknown as ClientType;
    const idsAndScores: Array<string> = await client.zrange(
      queue.toKey("failed"),
      0,
      -1,
      "WITHSCORES",
    );
    const failed: Array<{ id: string; failedAt: number }> = [];

    for (let index: number = 0; index + 1 < idsAndScores.length; index += 2) {
      failed.push({
        id: idsAndScores[index]!,
        failedAt: Number(idsAndScores[index + 1]) || 0,
      });
    }

    const kept: Array<KeptFailedJob> = [];

    for (let start: number = 0; start < failed.length; start += BATCH_SIZE) {
      const batch: Array<{ id: string; failedAt: number }> = failed.slice(
        start,
        start + BATCH_SIZE,
      );
      const pipeline: ReturnType<ClientType["pipeline"]> = client.pipeline();

      for (const job of batch) {
        pipeline.hget(queue.toKey(job.id), "name");
      }

      const names: Array<[Error | null, unknown]> = throwIfAnyCommandFailed(
        await pipeline.exec(),
      );

      batch.forEach(
        (job: { id: string; failedAt: number }, index: number): void => {
          const name: unknown = names[index]?.[1];

          if (typeof name === "string") {
            kept.push({ id: job.id, name: name, failedAt: job.failedAt });
          }
        },
      );
    }

    return kept;
  }

  /*
   * How many failed jobs `queueName` keeps, by the name their failures are
   * counted under (getJobGroupName): what the Health page offers to retry.
   */
  @CaptureSpan()
  public static async countKeptByName(
    queueName: QueueName,
  ): Promise<Map<string, number>> {
    const counts: Map<string, number> = new Map<string, number>();

    for (const job of await QueueFailedJobs.readKept(queueName)) {
      const name: string = QueueJobFailuresHealthUtil.getJobGroupName(job.name);

      counts.set(name, (counts.get(name) || 0) + 1);
    }

    return counts;
  }

  /*
   * Runs once more each failed job `queueName` keeps - those of `jobName`
   * only, when named - and says how many went back to wait.
   */
  @CaptureSpan()
  public static async retry(data: {
    queueName: QueueName;
    jobName?: string | null | undefined;
  }): Promise<number> {
    const queue: BullQueue = Queue.getQueue(data.queueName);
    const kept: Array<KeptFailedJob> = await QueueFailedJobs.readKept(
      data.queueName,
    );
    const chosen: Array<KeptFailedJob> = choose(kept, data.jobName);

    if (chosen.length === 0) {
      return 0;
    }

    if (chosen.length === kept.length) {
      // Each that failed until the last one read, back to wait together.
      await queue.retryJobs({
        state: "failed",
        count: BATCH_SIZE,
        timestamp: latestOf(chosen),
      });

      return chosen.length;
    }

    let retried: number = 0;

    for (const keptJob of chosen) {
      const job: Job | undefined = await queue.getJob(keptJob.id);

      if (!job) {
        continue;
      }

      try {
        await job.retry("failed");
        retried++;
      } catch (err) {
        await QueueFailedJobs.throwUnlessGone({ queue, id: keptJob.id, err });
      }
    }

    return retried;
  }

  /*
   * Removes each failed job `queueName` keeps - those of `jobName` only,
   * when named - with its data, and says how many went.
   */
  @CaptureSpan()
  public static async discard(data: {
    queueName: QueueName;
    jobName?: string | null | undefined;
  }): Promise<number> {
    const queue: BullQueue = Queue.getQueue(data.queueName);
    const kept: Array<KeptFailedJob> = await QueueFailedJobs.readKept(
      data.queueName,
    );
    const chosen: Array<KeptFailedJob> = choose(kept, data.jobName);

    if (chosen.length === 0) {
      return 0;
    }

    if (chosen.length === kept.length) {
      // Each that failed until the last one read.
      const removed: Array<string> = await queue.clean(
        Math.max(0, Date.now() - latestOf(chosen)),
        0,
        "failed",
      );

      return removed.length;
    }

    let discarded: number = 0;

    for (let start: number = 0; start < chosen.length; start += BATCH_SIZE) {
      const removed: Array<number> = await Promise.all(
        chosen
          .slice(start, start + BATCH_SIZE)
          .map((job: KeptFailedJob): Promise<number> => {
            return queue.remove(job.id);
          }),
      );

      discarded += removed.filter((count: number): boolean => {
        return count === 1;
      }).length;
    }

    return discarded;
  }

  /*
   * A retry that failed: a job no longer failed - retried or removed by
   * someone else since it was read - is passed over; anything else, Valkey
   * not answering, is thrown.
   */
  private static async throwUnlessGone(data: {
    queue: BullQueue;
    id: string;
    err: unknown;
  }): Promise<void> {
    const state: string = await data.queue.getJobState(data.id);

    if (state === "failed") {
      throw data.err;
    }

    logger.debug(
      `Queue ${data.queue.name}: failed job ${data.id} was not retried: it is ${state} now.`,
    );
  }
}
