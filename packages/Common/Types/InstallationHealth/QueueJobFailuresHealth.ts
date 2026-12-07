import { translationKey } from "../Translator";

/*
 * WHICH BACKGROUND JOBS KEEP FAILING, AS RULES (#12932).
 *
 * A background job that fails for good leaves a failed job in its queue -
 * BullMQ keeps the last 100 of each queue, however old - unless it was
 * added to remove itself when done (removeWhenDone: the monitor status and
 * state-change follow-ups among others), when it leaves only a log line.
 * So the failed jobs a queue keeps say nothing about now: one webhook that
 * timed out last month kept its queue red, and a follow-up that fails on
 * every run was never seen.
 *
 * Each job that fails for good is counted instead, by queue, job name and
 * minute, with the reason of its latest failure
 * (Server/Utils/InstanceHealth/QueueJobFailures). These rules read the
 * counts: the jobs that failed in the last hour, which OneUptime Health
 * lists on every edition, and the queues failing now - ten failures or
 * more in the last 15 minutes - which the doctor names and the Enterprise
 * queue pages show red. A run that stops at its time limit by design and
 * returns within its grace is no failure (QueueWorker.runJobWithTimeout,
 * #11133), so it is never counted.
 */

// The window the doctor judges a queue by.
export const QUEUE_JOB_FAILURES_RECENT_MS: number = 15 * 60 * 1000;

// The window the Health page lists failed jobs for.
export const QUEUE_JOB_FAILURES_LIST_MS: number = 60 * 60 * 1000;

// A queue with this many failures or more in the last 15 minutes is failing now.
export const QUEUE_JOB_FAILURES_FAILING_COUNT: number = 10;

// The longest job name kept: a longer one is cut.
export const QUEUE_JOB_NAME_MAX_LENGTH: number = 120;

// What stands for an id in a job's name, so that one job is counted once.
export const QUEUE_JOB_NAME_ID_MARK: string = "<id>";

// A job's failures in the last hour, as the Health page lists them.
export interface QueueJobFailureGroup {
  queue: string;
  // The job's name, its ids written <id> (getJobGroupName).
  job: string;
  // Its failures in the last hour, and those in the last 15 minutes of it.
  lastHour: number;
  lastFifteenMinutes: number;
  // When the first of them failed (ISO, to the minute), and the last.
  firstAt: string;
  lastAt: string;
  // Why the last failed: its first line, secrets taken out.
  reason: string;
  /*
   * How many failed jobs of it the queue keeps, however old, to retry or
   * discard (#12933): none for a job that removes itself when done. Null
   * when they could not be counted; left out by a server older than that.
   */
  kept?: number | null | undefined;
}

// What GET /admin/health/job-failures answers: never a job's body.
export interface QueueJobFailuresAnswer {
  // False when the counts could not be read: nothing is said of the jobs then.
  isChecked: boolean;
  checkedAt: string;
  // The most failures in the last 15 minutes first, then in the hour.
  jobs: Array<QueueJobFailureGroup>;
}

/*
 * One queue's failures, for the doctor and the Enterprise queue pages:
 * counted in the last 15 minutes and the last hour, with the latest
 * failure's job and reason (null when none failed in the hour).
 */
export interface InstallationHealthQueueFailures {
  lastFifteenMinutes: number;
  lastHour: number;
  lastAt: string | null;
  job: string | null;
  reason: string | null;
}

// A queue as the rules read it: its name and failures, null when they could not be read.
export interface QueueWithJobFailures {
  name: string;
  failures?: InstallationHealthQueueFailures | null | undefined;
}

// The finding's words and what fills them in.
export interface QueueJobFailureFindingWords {
  words: string;
  values: Record<string, string>;
  // Counts, by placeholder, in the reader's plural: {count, one, other}.
  plurals: Record<string, { count: number; one: string; other: string }>;
}

// "12 jobs failed": a queue's failures in the last 15 minutes.
export const INSTALLATION_HEALTH_QUEUE_JOB_FAILURES: Readonly<{
  one: string;
  other: string;
}> = {
  one: translationKey("{{count}} job failed"),
  other: translationKey("{{count}} jobs failed"),
};

// A queue failing now, alone or with others.
export const INSTALLATION_HEALTH_BACKGROUND_JOBS_FAILING_WORDS: Readonly<{
  one: string;
  several: string;
}> = {
  one: translationKey(
    "{{failures}} in the {{queue}} queue in the last 15 minutes. The latest, {{job}}, failed with: {{reason}}",
  ),
  several: translationKey(
    "{{failures}} in the {{queue}} queue in the last 15 minutes, and jobs keep failing in {{queues}} too. The latest, {{job}}, failed with: {{reason}}",
  ),
};

const UUID_PATTERN: RegExp =
  /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi;

// A run of 16 or more hex digits, or of 6 or more digits: an id, or a time.
const LONG_ID_PATTERN: RegExp = /[0-9a-f]{16,}|\d{6,}/gi;

const toCount: (value: unknown) => number = (value: unknown): number => {
  const count: number = typeof value === "number" ? value : Number(value);

  return Number.isFinite(count) && count > 0 ? Math.floor(count) : 0;
};

export default class QueueJobFailuresHealthUtil {
  /*
   * The name a job's failures are counted under: its name, each id in it -
   * a workflow's, a record's, a time - written <id>, so a job named after
   * what it works on is one job, not one a record. Cut at
   * QUEUE_JOB_NAME_MAX_LENGTH; "unknown" for a job with no name.
   */
  public static getJobGroupName(jobName: string | null | undefined): string {
    const name: string = String(jobName || "")
      .replace(UUID_PATTERN, QUEUE_JOB_NAME_ID_MARK)
      .replace(LONG_ID_PATTERN, QUEUE_JOB_NAME_ID_MARK)
      .trim();

    if (!name) {
      return "unknown";
    }

    return name.length > QUEUE_JOB_NAME_MAX_LENGTH
      ? name.substring(0, QUEUE_JOB_NAME_MAX_LENGTH)
      : name;
  }

  // The jobs that need a look first: the most failures now, then in the hour, then the latest.
  public static sortJobs(
    jobs: ReadonlyArray<QueueJobFailureGroup>,
  ): Array<QueueJobFailureGroup> {
    return [...jobs].sort(
      (a: QueueJobFailureGroup, b: QueueJobFailureGroup): number => {
        return (
          b.lastFifteenMinutes - a.lastFifteenMinutes ||
          b.lastHour - a.lastHour ||
          Date.parse(b.lastAt) - Date.parse(a.lastAt) ||
          a.queue.localeCompare(b.queue) ||
          a.job.localeCompare(b.job)
        );
      },
    );
  }

  // One queue's failures, from the jobs that failed in the hour: none, zero.
  public static summarizeQueue(
    jobs: ReadonlyArray<QueueJobFailureGroup>,
    queueName: string,
  ): InstallationHealthQueueFailures {
    let latest: QueueJobFailureGroup | null = null;
    let lastFifteenMinutes: number = 0;
    let lastHour: number = 0;

    for (const job of jobs) {
      if (job.queue !== queueName) {
        continue;
      }

      lastFifteenMinutes += toCount(job.lastFifteenMinutes);
      lastHour += toCount(job.lastHour);

      if (!latest || Date.parse(job.lastAt) > Date.parse(latest.lastAt)) {
        latest = job;
      }
    }

    return {
      lastFifteenMinutes,
      lastHour,
      lastAt: latest ? latest.lastAt : null,
      job: latest ? latest.job : null,
      reason: latest ? latest.reason : null,
    };
  }

  /*
   * A queue's failures as the server's JSON carries them: null for none,
   * or for what is not one.
   */
  public static toQueueFailures(
    value: unknown,
  ): InstallationHealthQueueFailures | null {
    if (!value || typeof value !== "object" || Array.isArray(value)) {
      return null;
    }

    const row: Record<string, unknown> = value as Record<string, unknown>;
    const textOf: (field: unknown) => string | null = (
      field: unknown,
    ): string | null => {
      return typeof field === "string" && field ? field : null;
    };

    return {
      lastFifteenMinutes: toCount(row["lastFifteenMinutes"]),
      lastHour: toCount(row["lastHour"]),
      lastAt: textOf(row["lastAt"]),
      job: textOf(row["job"]),
      reason: textOf(row["reason"]),
    };
  }

  // Whether a queue is failing now: ten failures or more in the last 15 minutes.
  public static isFailingNow(
    failures: InstallationHealthQueueFailures | null | undefined,
  ): boolean {
    return Boolean(
      failures &&
        toCount(failures.lastFifteenMinutes) >=
          QUEUE_JOB_FAILURES_FAILING_COUNT,
    );
  }

  /*
   * Whether the Enterprise queue pages show a queue as failing: by its
   * failures now, not by the failed jobs it keeps, however old they are.
   * Where its failures could not be read, by the failed jobs it keeps, as
   * before: a queue is never called healthy on what was not read.
   */
  public static isQueueFailing(data: {
    recentFailures: unknown;
    failedJobsKept: number;
  }): boolean {
    const recent: InstallationHealthQueueFailures | null =
      QueueJobFailuresHealthUtil.toQueueFailures(data.recentFailures);

    if (!recent) {
      return data.failedJobsKept > 0;
    }

    return QueueJobFailuresHealthUtil.isFailingNow(recent);
  }

  // Whether every queue's failures were read: only then were they checked.
  public static isChecked(
    queues: ReadonlyArray<QueueWithJobFailures>,
  ): boolean {
    return (
      queues.length > 0 &&
      queues.every((queue: QueueWithJobFailures): boolean => {
        return Boolean(queue.failures);
      })
    );
  }

  /*
   * The queues failing now, the most failures first: what the doctor's
   * finding names.
   */
  public static getFailingQueues(
    queues: ReadonlyArray<QueueWithJobFailures>,
  ): Array<{ name: string; failures: InstallationHealthQueueFailures }> {
    return queues
      .filter((queue: QueueWithJobFailures): boolean => {
        return QueueJobFailuresHealthUtil.isFailingNow(queue.failures);
      })
      .map(
        (
          queue: QueueWithJobFailures,
        ): { name: string; failures: InstallationHealthQueueFailures } => {
          return {
            name: queue.name,
            failures: queue.failures as InstallationHealthQueueFailures,
          };
        },
      )
      .sort(
        (
          a: { failures: InstallationHealthQueueFailures },
          b: { failures: InstallationHealthQueueFailures },
        ): number => {
          return b.failures.lastFifteenMinutes - a.failures.lastFifteenMinutes;
        },
      );
  }

  /*
   * The finding's words: the queue with the most failures in the last 15
   * minutes, the job that failed last in it and why, and the other queues
   * failing now. Null when none is.
   */
  public static getFailingWords(
    queues: ReadonlyArray<QueueWithJobFailures>,
  ): QueueJobFailureFindingWords | null {
    const failing: Array<{
      name: string;
      failures: InstallationHealthQueueFailures;
    }> = QueueJobFailuresHealthUtil.getFailingQueues(queues);
    const worst:
      | { name: string; failures: InstallationHealthQueueFailures }
      | undefined = failing[0];

    if (!worst) {
      return null;
    }

    const values: Record<string, string> = {
      queue: worst.name,
      job: worst.failures.job || "unknown",
      reason: worst.failures.reason || "-",
    };
    const plurals: Record<
      string,
      { count: number; one: string; other: string }
    > = {
      failures: {
        count: worst.failures.lastFifteenMinutes,
        ...INSTALLATION_HEALTH_QUEUE_JOB_FAILURES,
      },
    };

    if (failing.length === 1) {
      return {
        words: INSTALLATION_HEALTH_BACKGROUND_JOBS_FAILING_WORDS.one,
        values,
        plurals,
      };
    }

    return {
      words: INSTALLATION_HEALTH_BACKGROUND_JOBS_FAILING_WORDS.several,
      values: {
        ...values,
        queues: failing
          .slice(1)
          .map((queue: { name: string }): string => {
            return queue.name;
          })
          .join(", "),
      },
      plurals,
    };
  }
}
