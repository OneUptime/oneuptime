import {
  scrubSecretsFromMessage,
  SUPPORT_QUEUE_NAMES,
  toIsoOrNull,
} from "./AdminHealthProbes";
import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";
import Redis from "Common/Server/Infrastructure/Redis";
import logger from "Common/Server/Utils/Logger";
import {
  groupQueueFailureReasons,
  QUEUE_FAILED_JOBS_READ,
  QueueFailures,
  QueueFailuresAnswer,
  UNCHECKED_QUEUE_FAILURES,
} from "Common/Types/InstallationHealth/QueueFailures";

/*
 * What the Background Queues page's "Why jobs failed" card shows, on every
 * edition (#12785, Common/Types/InstallationHealth/QueueFailures): each
 * queue with failed jobs, how many failed and wait, and the reasons its
 * latest failed jobs gave, grouped. The failed jobs the support bundle
 * reads (getQueueDiagnostics), and only their reasons, with secrets
 * masked: never a job's data. A queue with no failed job is read no
 * further.
 */

type FailedJobs = Awaited<ReturnType<typeof Queue.getFailedJobsWithDetails>>;

const readQueueFailures: (
  queueName: QueueName,
) => Promise<QueueFailures | null> = async (
  queueName: QueueName,
): Promise<QueueFailures | null> => {
  const stats: Awaited<ReturnType<typeof Queue.getQueueStats>> =
    await Queue.getQueueStats(queueName);

  if (!stats.failed) {
    return null;
  }

  const jobs: FailedJobs = await Queue.getFailedJobsWithDetails(queueName, {
    start: 0,
    // An inclusive range: end = count - 1.
    end: QUEUE_FAILED_JOBS_READ - 1,
  });

  return {
    queueName: String(queueName),
    failed: stats.failed,
    waiting: stats.waiting,
    reasons: groupQueueFailureReasons(
      jobs.map(
        (
          job: FailedJobs[number],
        ): { failedReason: string | null; failedAt: string | null } => {
          return {
            failedReason: job.failedReason
              ? scrubSecretsFromMessage(String(job.failedReason))
              : null,
            failedAt: toIsoOrNull(job.finishedOn),
          };
        },
      ),
    ),
  };
};

export async function getQueueFailures(): Promise<QueueFailuresAnswer> {
  if (!Redis.isConnected()) {
    return UNCHECKED_QUEUE_FAILURES;
  }

  const queues: Array<QueueFailures> = [];
  const unreadQueues: Array<string> = [];

  for (const queueName of SUPPORT_QUEUE_NAMES) {
    try {
      const failures: QueueFailures | null = await readQueueFailures(queueName);

      if (failures) {
        queues.push(failures);
      }
    } catch (err) {
      logger.error(
        `AdminHealth: failed to read the failed jobs of the ${queueName} queue`,
      );
      logger.error(err);
      unreadQueues.push(String(queueName));
    }
  }

  queues.sort((a: QueueFailures, b: QueueFailures): number => {
    return (b.failed || 0) - (a.failed || 0);
  });

  return { checked: true, queues, unreadQueues };
}
