import { scrubSecretsFromMessage } from "./AdminHealthProbes";
import { QueueName } from "Common/Server/Infrastructure/Queue";
import QueueFailedJobs from "Common/Server/Infrastructure/QueueFailedJobs";
import QueueJobFailures from "Common/Server/Utils/InstanceHealth/QueueJobFailures";
import logger from "Common/Server/Utils/Logger";
import {
  QueueJobFailureGroup,
  QueueJobFailuresAnswer,
} from "Common/Types/InstallationHealth/QueueJobFailuresHealth";

/*
 * THE BACKGROUND JOBS THAT FAILED IN THE LAST HOUR, FOR ONEUPTIME HEALTH
 * (#12932).
 *
 * Each job that failed for good, counted by queue and name - the jobs that
 * remove themselves when done too - with when it first and last failed in
 * the hour and why it last did (QueueJobFailures): what the Health page
 * lists, on every edition. Never a job's data: its name, its counts, and
 * the first line of its last error, secrets taken out as a failed job's
 * reason is.
 *
 * And how many failed jobs of each the queue keeps (#12933), so the Health
 * page offers to retry or discard only what is there: a job that removes
 * itself when done keeps none. Read from the queues listed only - their ids
 * and names, never their data.
 */

// A job's failures as shown: its reason with secrets taken out.
function scrubJob(job: QueueJobFailureGroup): QueueJobFailureGroup {
  return { ...job, reason: scrubSecretsFromMessage(job.reason) };
}

/*
 * How many failed jobs each listed queue keeps, by job: null for a queue
 * whose jobs could not be read, so nothing is offered for it.
 */
async function readKept(
  jobs: ReadonlyArray<QueueJobFailureGroup>,
  queueNames: ReadonlyArray<string>,
): Promise<Map<string, Map<string, number> | null>> {
  const kept: Map<string, Map<string, number> | null> = new Map();
  const listed: Array<string> = Array.from(
    new Set(
      jobs.map((job: QueueJobFailureGroup): string => {
        return job.queue;
      }),
    ),
  ).filter((queueName: string): boolean => {
    return queueNames.includes(queueName);
  });

  await Promise.all(
    listed.map(async (queueName: string): Promise<void> => {
      try {
        kept.set(
          queueName,
          await QueueFailedJobs.countKeptByName(queueName as QueueName),
        );
      } catch (err) {
        logger.warn(
          `Could not read the failed jobs the ${queueName} queue keeps: ${(err as Error)?.message || String(err)}`,
        );
        kept.set(queueName, null);
      }
    }),
  );

  return kept;
}

// What GET /admin/health/job-failures answers: nothing is said of the jobs when they could not be read.
export async function getJobFailuresAnswer(
  queueNames: ReadonlyArray<string>,
  now: Date = new Date(),
): Promise<QueueJobFailuresAnswer> {
  const jobs: Array<QueueJobFailureGroup> | null = await QueueJobFailures.read(
    queueNames,
    now,
  );
  const kept: Map<string, Map<string, number> | null> = await readKept(
    jobs || [],
    queueNames,
  );

  return {
    isChecked: Boolean(jobs),
    checkedAt: now.toISOString(),
    jobs: (jobs || []).map(
      (job: QueueJobFailureGroup): QueueJobFailureGroup => {
        const counts: Map<string, number> | null | undefined = kept.get(
          job.queue,
        );

        return {
          ...scrubJob(job),
          kept: counts ? counts.get(job.job) || 0 : null,
        };
      },
    ),
  };
}
