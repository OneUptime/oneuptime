import Redis, { ClientType } from "../../Infrastructure/Redis";
import logger from "../Logger";
import { describeRunError } from "./ScheduledJobRuns";
import QueueJobFailuresHealthUtil, {
  InstallationHealthQueueFailures,
  QUEUE_JOB_FAILURES_LIST_MS,
  QUEUE_JOB_FAILURES_RECENT_MS,
  QueueJobFailureGroup,
} from "../../../Types/InstallationHealth/QueueJobFailuresHealth";

/*
 * EACH BACKGROUND JOB THAT FAILS, COUNTED BY NAME (#12932).
 *
 * The queue worker's "failed" listener (Infrastructure/QueueWorker) hands
 * every job that failed for good here - its last try, so a job BullMQ
 * tries again is counted once, when it gives up. A job added to remove
 * itself when done (removeWhenDone) leaves no failed job behind, and is
 * counted all the same.
 *
 * Each queue has one small Valkey hash an hour, its fields
 * "<minute>|<job name>" counting the failures of that minute, and one hash
 * holding each job's latest failure: when, and the first line of its
 * error with secrets taken out (describeRunError). Both are kept
 * TTL_IN_SECONDS - two days - after the last failure. Never a job's data.
 *
 * Reading every queue's last hour takes one round trip: two hashes of
 * counts and one of latest failures a queue. OneUptime Health reads them
 * on every edition (Types/InstallationHealth/QueueJobFailuresHealth).
 *
 * A count never fails or slows a job: the listener does not wait for it,
 * and one that cannot be written is dropped.
 */

const COUNTS_KEY_PREFIX: string = "queue-job-failures:";

const LATEST_KEY_PREFIX: string = "queue-job-failures-latest:";

// Two days: the last hour is read, and yesterday's is there to compare.
const TTL_IN_SECONDS: number = 48 * 60 * 60;

const MINUTE_MS: number = 60 * 1000;

const HOUR_MS: number = 60 * 60 * 1000;

// A job that failed, as the queue worker saw it.
export interface QueueJobFailure {
  queueName: string;
  jobName: string;
  error: unknown;
  at: Date;
}

/*
 * The part of a BullMQ job the "failed" listener reads to tell whether
 * the job failed for good: BullMQ sets finishedOn only when it does not
 * try the job again.
 */
export interface FailedQueueJob {
  name?: string | undefined;
  finishedOn?: number | undefined;
  attemptsMade?: number | undefined;
  opts?: { attempts?: number | undefined } | undefined;
}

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

const countOf: (value: unknown) => number = (value: unknown): number => {
  const count: number = Number(value);

  return Number.isFinite(count) && count > 0 ? Math.floor(count) : 0;
};

// A latest failure, as its hash holds it: null for what is not one.
const toLatest: (value: unknown) => { at: string; reason: string } | null = (
  value: unknown,
): { at: string; reason: string } | null => {
  if (typeof value !== "string" || !value) {
    return null;
  }

  try {
    const parsed: unknown = JSON.parse(value);

    if (!parsed || typeof parsed !== "object") {
      return null;
    }

    const at: number = Date.parse(String((parsed as { at?: unknown }).at));
    const reason: unknown = (parsed as { reason?: unknown }).reason;

    return {
      at: Number.isNaN(at) ? "" : new Date(at).toISOString(),
      reason: typeof reason === "string" ? reason : "",
    };
  } catch {
    return null;
  }
};

export default class QueueJobFailures {
  public static getCountsKey(queueName: string, hourStartMs: number): string {
    return `${COUNTS_KEY_PREFIX}${queueName}:${hourStartMs}`;
  }

  public static getLatestKey(queueName: string): string {
    return `${LATEST_KEY_PREFIX}${queueName}`;
  }

  /*
   * Whether BullMQ gave up on the job: it set finishedOn, or every try
   * was made. A try it makes again is not a failure yet.
   */
  public static isFinalFailure(
    job: FailedQueueJob | null | undefined,
  ): boolean {
    if (!job) {
      return false;
    }

    if (typeof job.finishedOn === "number") {
      return true;
    }

    const attempts: number = Math.max(1, countOf(job.opts?.attempts));

    return countOf(job.attemptsMade) >= attempts;
  }

  /*
   * Counts a job that failed for good. Never throws: a job is never
   * failed by its count, and a Valkey that cannot take it is said at
   * debug only - Valkey's own findings say when it is down.
   */
  public static async record(failure: QueueJobFailure): Promise<void> {
    try {
      const client: ClientType | null = Redis.getClient();

      if (!client || !Redis.isConnected()) {
        return;
      }

      const jobName: string = QueueJobFailuresHealthUtil.getJobGroupName(
        failure.jobName,
      );
      const at: number = failure.at.getTime();
      const hourStartMs: number = Math.floor(at / HOUR_MS) * HOUR_MS;
      const minuteStartMs: number = Math.floor(at / MINUTE_MS) * MINUTE_MS;
      const countsKey: string = QueueJobFailures.getCountsKey(
        failure.queueName,
        hourStartMs,
      );
      const latestKey: string = QueueJobFailures.getLatestKey(
        failure.queueName,
      );
      const transaction: ReturnType<ClientType["multi"]> = client.multi();

      transaction.hincrby(countsKey, `${minuteStartMs}|${jobName}`, 1);
      transaction.expire(countsKey, TTL_IN_SECONDS);
      transaction.hset(
        latestKey,
        jobName,
        JSON.stringify({
          at: failure.at.toISOString(),
          reason: describeRunError(failure.error),
        }),
      );
      transaction.expire(latestKey, TTL_IN_SECONDS);

      throwIfAnyCommandFailed(await transaction.exec());
    } catch (err) {
      logger.debug(
        `Could not count a failure of the background job ${failure.queueName}/${failure.jobName}: ${(err as Error)?.message || String(err)}`,
      );
    }
  }

  /*
   * The jobs of `queueNames` that failed in the hour before `now`, the
   * most failures in the last 15 minutes first. A minute's count is read
   * whole: the window starts with the minute it starts in. Null when
   * Valkey cannot be read, so nothing is said of the jobs.
   */
  public static async read(
    queueNames: ReadonlyArray<string>,
    now: Date = new Date(),
  ): Promise<Array<QueueJobFailureGroup> | null> {
    try {
      const client: ClientType | null = Redis.getClient();

      if (!client || !Redis.isConnected()) {
        return null;
      }

      const nowMs: number = now.getTime();
      const hourStartMs: number = Math.floor(nowMs / HOUR_MS) * HOUR_MS;
      const pipeline: ReturnType<ClientType["pipeline"]> = client.pipeline();

      for (const queueName of queueNames) {
        pipeline.hgetall(QueueJobFailures.getCountsKey(queueName, hourStartMs));
        pipeline.hgetall(
          QueueJobFailures.getCountsKey(queueName, hourStartMs - HOUR_MS),
        );
        pipeline.hgetall(QueueJobFailures.getLatestKey(queueName));
      }

      const results: Array<[Error | null, unknown]> = throwIfAnyCommandFailed(
        await pipeline.exec(),
      );

      const listFromMs: number =
        Math.floor((nowMs - QUEUE_JOB_FAILURES_LIST_MS) / MINUTE_MS) *
        MINUTE_MS;
      const recentFromMs: number =
        Math.floor((nowMs - QUEUE_JOB_FAILURES_RECENT_MS) / MINUTE_MS) *
        MINUTE_MS;
      const jobs: Array<QueueJobFailureGroup> = [];

      queueNames.forEach((queueName: string, index: number): void => {
        const counts: Array<Record<string, string>> = [
          (results[index * 3]?.[1] || {}) as Record<string, string>,
          (results[index * 3 + 1]?.[1] || {}) as Record<string, string>,
        ];
        const latest: Record<string, string> = (results[index * 3 + 2]?.[1] ||
          {}) as Record<string, string>;
        const byJob: Map<
          string,
          {
            lastHour: number;
            lastFifteenMinutes: number;
            firstMs: number;
            lastMs: number;
          }
        > = new Map();

        for (const hash of counts) {
          for (const [field, value] of Object.entries(hash)) {
            const separator: number = field.indexOf("|");
            const minuteMs: number = Number(field.substring(0, separator));
            const jobName: string = field.substring(separator + 1);
            const count: number = countOf(value);

            if (
              separator <= 0 ||
              !jobName ||
              !Number.isFinite(minuteMs) ||
              minuteMs < listFromMs ||
              // A server whose clock is ahead may have counted the next minute already.
              minuteMs > nowMs + MINUTE_MS ||
              count === 0
            ) {
              continue;
            }

            const entry: {
              lastHour: number;
              lastFifteenMinutes: number;
              firstMs: number;
              lastMs: number;
            } = byJob.get(jobName) || {
              lastHour: 0,
              lastFifteenMinutes: 0,
              firstMs: minuteMs,
              lastMs: minuteMs,
            };

            entry.lastHour += count;
            entry.lastFifteenMinutes += minuteMs >= recentFromMs ? count : 0;
            entry.firstMs = Math.min(entry.firstMs, minuteMs);
            entry.lastMs = Math.max(entry.lastMs, minuteMs);
            byJob.set(jobName, entry);
          }
        }

        for (const [jobName, entry] of byJob.entries()) {
          const last: { at: string; reason: string } | null = toLatest(
            latest[jobName],
          );
          // The latest failure's own time, when it is the one in this minute or after.
          const lastAt: string =
            last && last.at && Date.parse(last.at) >= entry.lastMs
              ? last.at
              : new Date(entry.lastMs).toISOString();

          jobs.push({
            queue: queueName,
            job: jobName,
            lastHour: entry.lastHour,
            lastFifteenMinutes: entry.lastFifteenMinutes,
            firstAt: new Date(entry.firstMs).toISOString(),
            lastAt: lastAt,
            reason: last ? last.reason : "",
          });
        }
      });

      return QueueJobFailuresHealthUtil.sortJobs(jobs);
    } catch (err) {
      logger.warn(
        `Could not read which background jobs failed: ${(err as Error)?.message || String(err)}`,
      );
      return null;
    }
  }

  /*
   * Each queue's failures in the hour before `now`, with its latest
   * failure's job and reason, read for every queue in one round trip: the
   * queue stats' status and the doctor's finding. Null when Valkey cannot
   * be read, so no queue is said to be failing, or not.
   */
  public static async readQueues(
    queueNames: ReadonlyArray<string>,
    now: Date = new Date(),
  ): Promise<Map<string, InstallationHealthQueueFailures> | null> {
    const jobs: Array<QueueJobFailureGroup> | null =
      await QueueJobFailures.read(queueNames, now);

    if (!jobs) {
      return null;
    }

    const byQueue: Map<string, InstallationHealthQueueFailures> = new Map();

    for (const queueName of queueNames) {
      byQueue.set(
        queueName,
        QueueJobFailuresHealthUtil.summarizeQueue(jobs, queueName),
      );
    }

    return byQueue;
  }
}
