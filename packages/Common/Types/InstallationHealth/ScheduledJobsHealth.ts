import { translationKey } from "../Translator";

/*
 * WHETHER EACH SCHEDULED JOB RUNS, AND HOW ITS RUNS END, AS RULES (#12929).
 *
 * OneUptime runs some 280 scheduled jobs: on-call escalations, heartbeat
 * checks, retention, certificate renewal, backups. Each run of one is
 * recorded in Valkey (Server/Utils/InstanceHealth/ScheduledJobRuns), with
 * or without an OpenTelemetry exporter: when it started and finished, how
 * it ended - it succeeded, failed, ran past its time limit, or was skipped
 * because its previous run was still going - and how many runs in a row
 * failed, and were skipped. The server reads the record of every job it
 * registers, with the job's schedule, and these rules say what is wrong:
 *
 *   - a job whose last SCHEDULED_JOB_RUNS_IN_A_ROW runs failed, or ran past
 *     their time limit, keeps failing;
 *   - a job whose last SCHEDULED_JOB_RUNS_IN_A_ROW runs were skipped takes
 *     longer than its schedule allows: it runs a fraction of the times it
 *     should;
 *   - a job that has not started for SCHEDULED_JOB_MISSED_INTERVALS of its
 *     intervals is not running: its schedule may be gone from Valkey. Never
 *     said of a job a dispatcher runs only when it has work (dispatchedBy):
 *     its dispatcher, a scheduled job too, is judged instead. A job with no
 *     run recorded is judged from when runs were first recorded
 *     (recordsSince), so on a new install, or a Valkey a restart emptied,
 *     nothing is said of it for three of its intervals.
 *
 * The Scheduled Jobs page of OneUptime Health lists every job with what
 * these rules make of it. InstallationHealth turns the jobs that do not
 * run, keep failing or are skipped into findings, and leaves out a job that
 * does not run on a queue no server works, or whose scheduled jobs are all
 * late: the queue's own finding says so (QueueWorkersHealth).
 *
 * Pure, with no Node or browser APIs.
 */

// Runs in a row that must fail, or be skipped, before a job is said to keep failing.
export const SCHEDULED_JOB_RUNS_IN_A_ROW: number = 3;

// Intervals a job may go without starting before it is said not to run.
export const SCHEDULED_JOB_MISSED_INTERVALS: number = 3;

/*
 * Time past those intervals before a job is said not to run: a staggered
 * schedule fires up to a minute into its minute, and a queue takes a moment
 * to reach a job that is due.
 */
export const SCHEDULED_JOB_NOT_RUNNING_GRACE_MS: number = 60 * 1000;

// The most jobs a finding names; the Scheduled Jobs page lists them all.
export const SCHEDULED_JOB_FINDING_MAX_NAMES: number = 8;

// How a run of a job ended.
export enum ScheduledJobOutcome {
  Success = "success",
  Failed = "failed",
  // Still going at the end of its time limit, so its queue job failed.
  TimedOut = "timed-out",
  // Not run: the job's previous run was still going.
  Skipped = "skipped",
}

export const isScheduledJobOutcome: (
  value: unknown,
) => value is ScheduledJobOutcome = (
  value: unknown,
): value is ScheduledJobOutcome => {
  return Object.values(ScheduledJobOutcome).includes(
    value as ScheduledJobOutcome,
  );
};

// A job's record of its runs. Each time is ISO; null when there is none.
export interface ScheduledJobRunRecord {
  // The last time its schedule ran it: a run that started, or one skipped.
  attemptedAt: string | null;
  // How that last time ended.
  outcome: ScheduledJobOutcome | null;
  // The last run that started: when it started and finished, and how long it took.
  startedAt: string | null;
  finishedAt: string | null;
  durationMs: number | null;
  // The last run that succeeded.
  succeededAt: string | null;
  // The last run that failed or ran past its time limit, and the first line of its error.
  failedAt: string | null;
  error: string | null;
  // Runs in a row that failed or ran past their time limit: none since the last success.
  failuresInARow: number;
  // Runs in a row skipped because the previous run was still going.
  skipsInARow: number;
}

// A scheduled job, as a server registers it, with the record of its runs.
export interface ScheduledJob {
  name: string;
  // Its schedule, a cron expression, as registered.
  schedule: string;
  // The queue its runs are queued on.
  queue: string;
  // On-call paging, escalations, heartbeat checks: the Workers' CRITICAL_CRON_JOB_NAMES.
  isCritical: boolean;
  /*
   * The job that runs it when it has work, as it has no schedule of its
   * own (CronOptions.dispatchedBy); null for a job with a schedule.
   */
  dispatchedBy: string | null;
  // The longest gap between two runs of its schedule, in ms; null when it could not be read.
  intervalMs: number | null;
  // Null while no run of it is recorded.
  record: ScheduledJobRunRecord | null;
}

// What a job's runs say of it, worst first.
export enum ScheduledJobState {
  // Has not started for SCHEDULED_JOB_MISSED_INTERVALS of its intervals.
  NotRunning = "not-running",
  // Its last runs failed, or ran past their time limit.
  Failing = "failing",
  // Its last runs were skipped: its previous run was still going.
  Skipped = "skipped",
  // No run recorded yet, and too early to say it should have run.
  NoRunYet = "no-run-yet",
  Ok = "ok",
}

// What a job's runs say of it, and since when it has not run (ISO) when it has not.
export interface ScheduledJobVerdict {
  state: ScheduledJobState;
  notRunningSince: string | null;
}

// A job as the Scheduled Jobs page lists it: what its runs say of it.
export interface ScheduledJobsAnswerJob extends ScheduledJob {
  state: ScheduledJobState;
  notRunningSince: string | null;
}

// Why the jobs could not be listed.
export enum ScheduledJobsNotCheckedReason {
  // The server that answered does not run the background jobs' code (ENABLED_FEATURES leaves the workers out).
  NoJobsHere = "no-jobs-here",
  // Valkey, which holds the records, could not be read.
  RecordsUnreadable = "records-unreadable",
}

// /api/admin/health/scheduled-jobs: every scheduled job, the worst first.
export interface ScheduledJobsAnswer {
  // False when they could not be read: then `reason` says why, and `jobs` is empty.
  isChecked: boolean;
  reason: ScheduledJobsNotCheckedReason | null;
  // Since when runs are recorded (ISO); null when not checked.
  recordsSince: string | null;
  checkedAt: string;
  jobs: Array<ScheduledJobsAnswerJob>;
}

// The order the page lists jobs in: the worst first.
export const SCHEDULED_JOB_STATE_ORDER: ReadonlyArray<ScheduledJobState> = [
  ScheduledJobState.NotRunning,
  ScheduledJobState.Failing,
  ScheduledJobState.Skipped,
  ScheduledJobState.NoRunYet,
  ScheduledJobState.Ok,
];

// A job a finding names.
export interface InstallationHealthScheduledJob {
  name: string;
  queue: string;
  isCritical: boolean;
}

/*
 * The jobs that are wrong, for InstallationHealth: each list the critical
 * jobs first, then the worst.
 */
export interface InstallationHealthScheduledJobs {
  // Not started for three of their intervals, each since when (ISO): the longest first.
  notRunning: Array<InstallationHealthScheduledJob & { since: string }>;
  // Their last runs failed: the most in a row first, each with its last error.
  failing: Array<
    InstallationHealthScheduledJob & { runs: number; error: string }
  >;
  // Their last runs were skipped: the most in a row first.
  skipped: Array<InstallationHealthScheduledJob & { runs: number }>;
}

// A finding's words, what fills them in, and whether it is something to fix.
export interface ScheduledJobFindingWords {
  words: string;
  isFix: boolean;
  values: Record<string, string>;
  // Counts, by placeholder, in the reader's plural: {count, one, other}.
  plurals: Record<string, { count: number; one: string; other: string }>;
  // Times (ISO), by placeholder, in the reader's zone.
  times: Record<string, string>;
}

// "3 runs": how many runs in a row failed or were skipped.
export const INSTALLATION_HEALTH_SCHEDULED_JOB_RUNS: Readonly<{
  one: string;
  other: string;
}> = {
  one: translationKey("{{count}} run"),
  other: translationKey("{{count}} runs"),
};

// "4 scheduled jobs", for several jobs at once (always more than one).
export const INSTALLATION_HEALTH_SCHEDULED_JOB_COUNT: Readonly<{
  one: string;
  other: string;
}> = {
  one: translationKey("{{count}} scheduled job"),
  other: translationKey("{{count}} scheduled jobs"),
};

// Jobs that have not run: one, or several.
export const INSTALLATION_HEALTH_SCHEDULED_JOB_NOT_RUNNING_WORDS: Readonly<{
  one: string;
  several: string;
}> = {
  one: translationKey(
    "The scheduled job {{job}} has not run since {{time}}: three of its intervals have passed without a run.",
  ),
  several: translationKey(
    "{{jobs}} have not run for three of their intervals or more: {{names}}.",
  ),
};

// Jobs whose last runs failed: one, or several.
export const INSTALLATION_HEALTH_SCHEDULED_JOB_FAILING_WORDS: Readonly<{
  one: string;
  several: string;
}> = {
  one: translationKey(
    "The scheduled job {{job}} failed its last {{runs}}. The last error: {{error}}",
  ),
  several: translationKey(
    "{{jobs}} keep failing: {{names}}. {{job}} failed its last {{runs}}, the last with: {{error}}",
  ),
};

// Jobs whose last runs were skipped, their previous run still going: one, or several, and their fix.
export const INSTALLATION_HEALTH_SCHEDULED_JOB_SKIPPED_WORDS: Readonly<{
  one: string;
  several: string;
  fix: string;
}> = {
  one: translationKey(
    "The scheduled job {{job}} was skipped its last {{runs}} because its previous run was still going, so it runs less often than its schedule says.",
  ),
  several: translationKey(
    "{{jobs}} were skipped their last runs because their previous run was still going, so they run less often than their schedules say: {{names}}.",
  ),
  fix: translationKey(
    "A run takes longer than the job's schedule allows. Read the log of the servers that work the queues for why, such as a slow database, and give them more memory and CPU.",
  ),
};

const parseTime: (value: string | null | undefined) => number | null = (
  value: string | null | undefined,
): number | null => {
  if (!value) {
    return null;
  }

  const at: number = Date.parse(value);

  return Number.isNaN(at) ? null : at;
};

// Critical jobs first, then by `rank`, the highest first; as read when even.
const worstFirst: <T extends InstallationHealthScheduledJob>(
  jobs: Array<T>,
  rank: (job: T) => number,
) => Array<T> = <T extends InstallationHealthScheduledJob>(
  jobs: Array<T>,
  rank: (job: T) => number,
): Array<T> => {
  return jobs
    .map((job: T, index: number): { job: T; index: number } => {
      return { job, index };
    })
    .sort(
      (a: { job: T; index: number }, b: { job: T; index: number }): number => {
        return (
          Number(b.job.isCritical) - Number(a.job.isCritical) ||
          rank(b.job) - rank(a.job) ||
          a.index - b.index
        );
      },
    )
    .map((entry: { job: T }): T => {
      return entry.job;
    });
};

export default class ScheduledJobsHealthUtil {
  /*
   * Since when a job has not started (ISO), once SCHEDULED_JOB_MISSED_INTERVALS
   * of its intervals have passed without a start; null while it runs, for a
   * job a dispatcher runs, and for one whose interval is not known. A job
   * with no run recorded is counted from when runs were first recorded.
   */
  public static getNotRunningSince(data: {
    job: ScheduledJob;
    recordsSince: string;
    now: Date;
  }): string | null {
    const job: ScheduledJob = data.job;

    if (job.dispatchedBy || !job.intervalMs || job.intervalMs <= 0) {
      return null;
    }

    const since: number | null =
      parseTime(job.record?.attemptedAt) ?? parseTime(data.recordsSince);

    if (since === null) {
      return null;
    }

    const allowedMs: number =
      SCHEDULED_JOB_MISSED_INTERVALS * job.intervalMs +
      SCHEDULED_JOB_NOT_RUNNING_GRACE_MS;

    return data.now.getTime() - since > allowedMs
      ? new Date(since).toISOString()
      : null;
  }

  // What a job's runs say of it: the worst that holds.
  public static judge(data: {
    job: ScheduledJob;
    recordsSince: string;
    now: Date;
  }): ScheduledJobVerdict {
    const notRunningSince: string | null =
      ScheduledJobsHealthUtil.getNotRunningSince(data);

    if (notRunningSince) {
      return { state: ScheduledJobState.NotRunning, notRunningSince };
    }

    const record: ScheduledJobRunRecord | null = data.job.record;

    if (record && record.failuresInARow >= SCHEDULED_JOB_RUNS_IN_A_ROW) {
      return { state: ScheduledJobState.Failing, notRunningSince: null };
    }

    if (record && record.skipsInARow >= SCHEDULED_JOB_RUNS_IN_A_ROW) {
      return { state: ScheduledJobState.Skipped, notRunningSince: null };
    }

    if (!record || !record.attemptedAt) {
      return { state: ScheduledJobState.NoRunYet, notRunningSince: null };
    }

    return { state: ScheduledJobState.Ok, notRunningSince: null };
  }

  /*
   * Every job with what its runs say of it, for the Scheduled Jobs page:
   * the worst first, critical jobs first within each, then by name.
   */
  public static listForPage(data: {
    jobs: ReadonlyArray<ScheduledJob>;
    recordsSince: string;
    now: Date;
  }): Array<ScheduledJobsAnswerJob> {
    const rank: (state: ScheduledJobState) => number = (
      state: ScheduledJobState,
    ): number => {
      return SCHEDULED_JOB_STATE_ORDER.indexOf(state);
    };

    return data.jobs
      .map((job: ScheduledJob): ScheduledJobsAnswerJob => {
        const verdict: ScheduledJobVerdict = ScheduledJobsHealthUtil.judge({
          job,
          recordsSince: data.recordsSince,
          now: data.now,
        });

        return {
          ...job,
          state: verdict.state,
          notRunningSince: verdict.notRunningSince,
        };
      })
      .sort((a: ScheduledJobsAnswerJob, b: ScheduledJobsAnswerJob): number => {
        return (
          rank(a.state) - rank(b.state) ||
          Number(b.isCritical) - Number(a.isCritical) ||
          a.name.localeCompare(b.name)
        );
      });
  }

  // The jobs that are wrong, for InstallationHealth's findings.
  public static getVerdict(data: {
    jobs: ReadonlyArray<ScheduledJob>;
    recordsSince: string;
    now: Date;
  }): InstallationHealthScheduledJobs {
    const notRunning: InstallationHealthScheduledJobs["notRunning"] = [];
    const failing: InstallationHealthScheduledJobs["failing"] = [];
    const skipped: InstallationHealthScheduledJobs["skipped"] = [];

    for (const job of data.jobs) {
      const verdict: ScheduledJobVerdict = ScheduledJobsHealthUtil.judge({
        job,
        recordsSince: data.recordsSince,
        now: data.now,
      });
      const named: InstallationHealthScheduledJob = {
        name: job.name,
        queue: job.queue,
        isCritical: job.isCritical,
      };

      if (verdict.state === ScheduledJobState.NotRunning) {
        notRunning.push({ ...named, since: verdict.notRunningSince! });
      } else if (verdict.state === ScheduledJobState.Failing) {
        failing.push({
          ...named,
          runs: job.record!.failuresInARow,
          error: (job.record!.error || "").trim(),
        });
      } else if (verdict.state === ScheduledJobState.Skipped) {
        skipped.push({ ...named, runs: job.record!.skipsInARow });
      }
    }

    return {
      notRunning: worstFirst(notRunning, (job: { since: string }): number => {
        return data.now.getTime() - (parseTime(job.since) ?? 0);
      }),
      failing: worstFirst(failing, (job: { runs: number }): number => {
        return job.runs;
      }),
      skipped: worstFirst(skipped, (job: { runs: number }): number => {
        return job.runs;
      }),
    };
  }

  // The names a finding lists: at most SCHEDULED_JOB_FINDING_MAX_NAMES, then an ellipsis.
  public static listNames(
    jobs: ReadonlyArray<InstallationHealthScheduledJob>,
  ): string {
    const names: Array<string> = jobs
      .slice(0, SCHEDULED_JOB_FINDING_MAX_NAMES)
      .map((job: InstallationHealthScheduledJob): string => {
        return job.name;
      });

    return jobs.length > SCHEDULED_JOB_FINDING_MAX_NAMES
      ? `${names.join(", ")}, …`
      : names.join(", ");
  }

  /*
   * The finding about the jobs that do not run, but for those on a queue
   * that is stalled (no server works it, or its scheduled jobs are all
   * late): the queue's finding names that. Something to fix when a
   * critical job is among them. Null when no job is left.
   */
  public static getNotRunningWords(
    verdict: InstallationHealthScheduledJobs,
    stalledQueues: ReadonlyArray<string>,
  ): ScheduledJobFindingWords | null {
    const jobs: InstallationHealthScheduledJobs["notRunning"] =
      verdict.notRunning.filter(
        (job: InstallationHealthScheduledJob): boolean => {
          return !stalledQueues.includes(job.queue);
        },
      );
    const first: (typeof jobs)[number] | undefined = jobs[0];

    if (!first) {
      return null;
    }

    const isFix: boolean = jobs.some(
      (job: InstallationHealthScheduledJob): boolean => {
        return job.isCritical;
      },
    );

    if (jobs.length === 1) {
      return {
        words: INSTALLATION_HEALTH_SCHEDULED_JOB_NOT_RUNNING_WORDS.one,
        isFix,
        values: { job: first.name },
        plurals: {},
        times: { time: first.since },
      };
    }

    return {
      words: INSTALLATION_HEALTH_SCHEDULED_JOB_NOT_RUNNING_WORDS.several,
      isFix,
      values: { names: ScheduledJobsHealthUtil.listNames(jobs) },
      plurals: {
        jobs: {
          count: jobs.length,
          ...INSTALLATION_HEALTH_SCHEDULED_JOB_COUNT,
        },
      },
      times: {},
    };
  }

  /*
   * The finding about the jobs whose last runs failed: something to fix
   * when a critical job is among them. Null when none did.
   */
  public static getFailingWords(
    verdict: InstallationHealthScheduledJobs,
  ): ScheduledJobFindingWords | null {
    const failing:
      | InstallationHealthScheduledJobs["failing"][number]
      | undefined = verdict.failing[0];

    if (!failing) {
      return null;
    }

    const runs: { count: number; one: string; other: string } = {
      count: failing.runs,
      ...INSTALLATION_HEALTH_SCHEDULED_JOB_RUNS,
    };
    const isFix: boolean = verdict.failing.some(
      (job: InstallationHealthScheduledJob): boolean => {
        return job.isCritical;
      },
    );
    const values: Record<string, string> = {
      job: failing.name,
      error: failing.error || "-",
    };

    if (verdict.failing.length === 1) {
      return {
        words: INSTALLATION_HEALTH_SCHEDULED_JOB_FAILING_WORDS.one,
        isFix,
        values,
        plurals: { runs },
        times: {},
      };
    }

    return {
      words: INSTALLATION_HEALTH_SCHEDULED_JOB_FAILING_WORDS.several,
      isFix,
      values: {
        ...values,
        names: ScheduledJobsHealthUtil.listNames(verdict.failing),
      },
      plurals: {
        runs,
        jobs: {
          count: verdict.failing.length,
          ...INSTALLATION_HEALTH_SCHEDULED_JOB_COUNT,
        },
      },
      times: {},
    };
  }

  /*
   * The finding about the jobs whose last runs were skipped, their previous
   * run still going: worth a look, as they run less often than they should.
   * Null when none was.
   */
  public static getSkippedWords(
    verdict: InstallationHealthScheduledJobs,
  ): ScheduledJobFindingWords | null {
    const skipped:
      | InstallationHealthScheduledJobs["skipped"][number]
      | undefined = verdict.skipped[0];

    if (!skipped) {
      return null;
    }

    if (verdict.skipped.length === 1) {
      return {
        words: INSTALLATION_HEALTH_SCHEDULED_JOB_SKIPPED_WORDS.one,
        isFix: false,
        values: { job: skipped.name },
        plurals: {
          runs: {
            count: skipped.runs,
            ...INSTALLATION_HEALTH_SCHEDULED_JOB_RUNS,
          },
        },
        times: {},
      };
    }

    return {
      words: INSTALLATION_HEALTH_SCHEDULED_JOB_SKIPPED_WORDS.several,
      isFix: false,
      values: { names: ScheduledJobsHealthUtil.listNames(verdict.skipped) },
      plurals: {
        jobs: {
          count: verdict.skipped.length,
          ...INSTALLATION_HEALTH_SCHEDULED_JOB_COUNT,
        },
      },
      times: {},
    };
  }
}
