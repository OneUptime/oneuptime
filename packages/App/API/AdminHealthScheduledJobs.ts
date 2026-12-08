import JobDictionary, {
  ScheduledJobRegistration,
} from "../FeatureSet/Workers/Utils/JobDictionary";
import { scrubSecretsFromMessage } from "./AdminHealthProbes";
import ScheduledJobRuns, {
  ScheduledJobRunsReading,
} from "Common/Server/Utils/InstanceHealth/ScheduledJobRuns";
import CronTab from "Common/Server/Utils/CronTab";
import ScheduledJobsHealthUtil, {
  InstallationHealthScheduledJobs,
  ScheduledJob,
  ScheduledJobRunRecord,
  ScheduledJobsAnswer,
  ScheduledJobsNotCheckedReason,
} from "Common/Types/InstallationHealth/ScheduledJobsHealth";

/*
 * THE SCHEDULED JOBS, AND HOW THEIR RUNS WENT, FOR ONEUPTIME HEALTH (#12929).
 *
 * Every scheduled job this server registers (RunCron, JobDictionary's
 * scheduled jobs: the Workers feature set registers them in every process
 * that loads it, whether it works the queues or not), with its schedule,
 * its queue, and the record of its runs Valkey keeps (ScheduledJobRuns).
 * Read by the doctor, for its findings, and by the Scheduled Jobs page, in
 * every edition. Nothing here needs an OpenTelemetry exporter.
 */

// The longest gap between two runs of each schedule, in ms: a schedule's never changes.
const intervalsBySchedule: Map<string, number | null> = new Map<
  string,
  number | null
>();

function getIntervalMs(schedule: string): number | null {
  if (!intervalsBySchedule.has(schedule)) {
    const seconds: number | null = CronTab.getIntervalInSeconds(schedule);
    intervalsBySchedule.set(schedule, seconds ? seconds * 1000 : null);
  }

  return intervalsBySchedule.get(schedule) ?? null;
}

// A record as shown: its error with secrets taken out, as a failed job's reason is.
function scrubRecord(
  record: ScheduledJobRunRecord | null,
): ScheduledJobRunRecord | null {
  if (!record || !record.error) {
    return record;
  }

  return { ...record, error: scrubSecretsFromMessage(record.error) };
}

export type ScheduledJobsReading =
  | { jobs: Array<ScheduledJob>; recordsSince: string }
  | { reason: ScheduledJobsNotCheckedReason };

/*
 * Every scheduled job registered here, with its record; or why they could
 * not be read: this server runs none of the jobs' code, or Valkey could
 * not be read.
 */
export async function readScheduledJobs(
  now: Date = new Date(),
): Promise<ScheduledJobsReading> {
  const registrations: Array<ScheduledJobRegistration> =
    JobDictionary.getScheduledJobs();

  if (registrations.length === 0) {
    return { reason: ScheduledJobsNotCheckedReason.NoJobsHere };
  }

  const reading: ScheduledJobRunsReading | null = await ScheduledJobRuns.read(
    registrations.map((registration: ScheduledJobRegistration): string => {
      return registration.jobName;
    }),
    now,
  );

  if (!reading) {
    return { reason: ScheduledJobsNotCheckedReason.RecordsUnreadable };
  }

  return {
    recordsSince: reading.recordsSince,
    jobs: registrations.map(
      (registration: ScheduledJobRegistration): ScheduledJob => {
        return {
          name: registration.jobName,
          schedule: registration.schedule,
          queue: registration.queueName,
          isCritical: registration.isCritical,
          dispatchedBy: registration.dispatchedBy,
          intervalMs: getIntervalMs(registration.schedule),
          record: scrubRecord(
            reading.records.get(registration.jobName) || null,
          ),
        };
      },
    ),
  };
}

/*
 * The jobs that keep failing, are skipped, or do not run, for the doctor's
 * findings; null when they could not be read, so the check is not counted
 * as made.
 */
export async function readScheduledJobsVerdict(
  now: Date = new Date(),
): Promise<InstallationHealthScheduledJobs | null> {
  const reading: ScheduledJobsReading = await readScheduledJobs(now);

  if ("reason" in reading) {
    return null;
  }

  return ScheduledJobsHealthUtil.getVerdict({
    jobs: reading.jobs,
    recordsSince: reading.recordsSince,
    now,
  });
}

// What the Scheduled Jobs page reads (GET /api/admin/health/scheduled-jobs).
export async function getScheduledJobsAnswer(
  now: Date = new Date(),
): Promise<ScheduledJobsAnswer> {
  const reading: ScheduledJobsReading = await readScheduledJobs(now);

  if ("reason" in reading) {
    return {
      isChecked: false,
      reason: reading.reason,
      recordsSince: null,
      checkedAt: now.toISOString(),
      jobs: [],
    };
  }

  return {
    isChecked: true,
    reason: null,
    recordsSince: reading.recordsSince,
    checkedAt: now.toISOString(),
    jobs: ScheduledJobsHealthUtil.listForPage({
      jobs: reading.jobs,
      recordsSince: reading.recordsSince,
      now,
    }),
  };
}
