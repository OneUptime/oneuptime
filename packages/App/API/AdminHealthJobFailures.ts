import { scrubSecretsFromText } from "./AdminHealthProbes";
import QueueJobFailures from "Common/Server/Utils/InstanceHealth/QueueJobFailures";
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
 */

// A job's failures as shown: its reason with secrets taken out.
function scrubJob(job: QueueJobFailureGroup): QueueJobFailureGroup {
  return { ...job, reason: scrubSecretsFromText(job.reason) };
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

  return {
    isChecked: Boolean(jobs),
    checkedAt: now.toISOString(),
    jobs: (jobs || []).map(scrubJob),
  };
}
