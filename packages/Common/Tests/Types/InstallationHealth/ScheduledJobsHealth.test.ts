import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_GUIDES,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { InstallationHealthQueue } from "../../../Types/InstallationHealth/QueueWorkersHealth";
import ScheduledJobsHealthUtil, {
  INSTALLATION_HEALTH_SCHEDULED_JOB_SKIPPED_WORDS,
  InstallationHealthScheduledJobs,
  SCHEDULED_JOB_FINDING_MAX_NAMES,
  ScheduledJob,
  ScheduledJobOutcome,
  ScheduledJobRunRecord,
  ScheduledJobState,
  ScheduledJobsAnswerJob,
} from "../../../Types/InstallationHealth/ScheduledJobsHealth";
import { slugifyMarkdownHeading } from "../../../Server/Types/MarkdownSlugify";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * #12929: WHETHER EACH SCHEDULED JOB RUNS, AND HOW ITS RUNS END, AS RULES.
 *
 * Each run of a scheduled job leaves a record in Valkey. A job whose last
 * three runs failed keeps failing, one whose last three were skipped runs
 * less often than it should, and one that has not started for three of
 * its intervals does not run: never said of a job a dispatcher runs, nor
 * before three intervals passed since runs were first recorded.
 */

const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

const MINUTE: number = 60 * 1000;

const minutesAgo: (minutes: number) => string = (minutes: number): string => {
  return new Date(NOW.getTime() - minutes * MINUTE).toISOString();
};

// Runs recorded for a week: every job had time to run.
const LONG_AGO: string = minutesAgo(7 * 24 * 60);

function record(
  overrides: Partial<ScheduledJobRunRecord> = {},
): ScheduledJobRunRecord {
  return {
    attemptedAt: minutesAgo(1),
    outcome: ScheduledJobOutcome.Success,
    startedAt: minutesAgo(1),
    finishedAt: minutesAgo(1),
    durationMs: 1200,
    succeededAt: minutesAgo(1),
    failedAt: null,
    error: null,
    failuresInARow: 0,
    skipsInARow: 0,
    ...overrides,
  };
}

// A job run every minute, whose last run succeeded a minute ago.
function job(overrides: Partial<ScheduledJob> = {}): ScheduledJob {
  return {
    name: "Monitor:CheckHeartbeat",
    schedule: "* * * * *",
    queue: "Worker",
    isCritical: false,
    dispatchedBy: null,
    intervalMs: MINUTE,
    record: record(),
    ...overrides,
  };
}

function stateOf(
  scheduledJob: ScheduledJob,
  recordsSince: string = LONG_AGO,
): ScheduledJobState {
  return ScheduledJobsHealthUtil.judge({
    job: scheduledJob,
    recordsSince,
    now: NOW,
  }).state;
}

const failing: (runs: number) => Partial<ScheduledJobRunRecord> = (
  runs: number,
): Partial<ScheduledJobRunRecord> => {
  return {
    outcome: ScheduledJobOutcome.Failed,
    failedAt: minutesAgo(1),
    error: "connect ECONNREFUSED 10.0.0.4:5432",
    failuresInARow: runs,
  };
};

describe("a job's runs", () => {
  test("that succeeded last are fine", () => {
    expect(stateOf(job())).toBe(ScheduledJobState.Ok);
  });

  test("keep failing from the third failed run in a row, not before", () => {
    expect(stateOf(job({ record: record(failing(2)) }))).toBe(
      ScheduledJobState.Ok,
    );
    expect(stateOf(job({ record: record(failing(3)) }))).toBe(
      ScheduledJobState.Failing,
    );
  });

  test("past their time limit count as failed", () => {
    expect(
      stateOf(
        job({
          record: record({
            ...failing(4),
            outcome: ScheduledJobOutcome.TimedOut,
          }),
        }),
      ),
    ).toBe(ScheduledJobState.Failing);
  });

  test("skipped three times in a row, the previous run still going, are said so", () => {
    expect(
      stateOf(
        job({
          record: record({
            outcome: ScheduledJobOutcome.Skipped,
            skipsInARow: 2,
          }),
        }),
      ),
    ).toBe(ScheduledJobState.Ok);
    expect(
      stateOf(
        job({
          record: record({
            outcome: ScheduledJobOutcome.Skipped,
            skipsInARow: 3,
          }),
        }),
      ),
    ).toBe(ScheduledJobState.Skipped);
  });
});

describe("a job that has not run", () => {
  test("for three of its intervals, and a minute's grace, does not run, since its last run", () => {
    const hourly: Partial<ScheduledJob> = {
      schedule: "0 * * * *",
      intervalMs: 60 * MINUTE,
    };

    expect(
      stateOf(
        job({ ...hourly, record: record({ attemptedAt: minutesAgo(180) }) }),
      ),
    ).toBe(ScheduledJobState.Ok);

    const verdict: ReturnType<typeof ScheduledJobsHealthUtil.judge> =
      ScheduledJobsHealthUtil.judge({
        job: job({
          ...hourly,
          record: record({ attemptedAt: minutesAgo(182) }),
        }),
        recordsSince: LONG_AGO,
        now: NOW,
      });

    expect(verdict).toEqual({
      state: ScheduledJobState.NotRunning,
      notRunningSince: minutesAgo(182),
    });
  });

  test("says so before it says the job fails: its last failure is old news", () => {
    expect(
      stateOf(
        job({ record: record({ ...failing(5), attemptedAt: minutesAgo(10) }) }),
      ),
    ).toBe(ScheduledJobState.NotRunning);
  });

  test("with no run recorded is judged from when runs were first recorded", () => {
    // A new install, or a Valkey a restart emptied: too early to say.
    expect(stateOf(job({ record: null }), minutesAgo(2))).toBe(
      ScheduledJobState.NoRunYet,
    );
    expect(stateOf(job({ record: null }), minutesAgo(5))).toBe(
      ScheduledJobState.NotRunning,
    );
  });

  test("is never said not to run when a dispatcher runs it: its dispatcher is judged", () => {
    expect(
      stateOf(
        job({
          name: "OwnerNotifications:Monitor",
          dispatchedBy: "OwnerNotifications:Dispatch",
          record: null,
        }),
      ),
    ).toBe(ScheduledJobState.NoRunYet);
    expect(
      stateOf(
        job({
          dispatchedBy: "OwnerNotifications:Dispatch",
          record: record({ attemptedAt: minutesAgo(600) }),
        }),
      ),
    ).toBe(ScheduledJobState.Ok);
  });

  test("is never said not to run when its schedule's interval is not known", () => {
    expect(stateOf(job({ intervalMs: null, record: null }))).toBe(
      ScheduledJobState.NoRunYet,
    );
  });
});

describe("the Scheduled Jobs page", () => {
  test("lists the jobs that need a look first, critical jobs first, then by name", () => {
    const listed: Array<ScheduledJobsAnswerJob> =
      ScheduledJobsHealthUtil.listForPage({
        jobs: [
          job({ name: "B:Fine" }),
          job({ name: "A:Fine" }),
          job({ name: "Z:New", record: null, intervalMs: 24 * 60 * MINUTE }),
          job({ name: "C:Failing", record: record(failing(3)) }),
          job({
            name: "D:Escalation",
            isCritical: true,
            record: record(failing(3)),
          }),
          job({
            name: "E:Stopped",
            record: record({ attemptedAt: minutesAgo(60) }),
          }),
        ],
        recordsSince: minutesAgo(60),
        now: NOW,
      });

    expect(
      listed.map((entry: ScheduledJobsAnswerJob): string => {
        return `${entry.name} ${entry.state}`;
      }),
    ).toEqual([
      "E:Stopped not-running",
      "D:Escalation failing",
      "C:Failing failing",
      "Z:New no-run-yet",
      "A:Fine ok",
      "B:Fine ok",
    ]);
    expect(listed[0]!.notRunningSince).toBe(minutesAgo(60));
  });
});

const ALL_WORKED: Array<InstallationHealthQueue> = [
  "Worker",
  "WorkerCritical",
  "WorkerNotifications",
].map((name: string): InstallationHealthQueue => {
  return { name, waiting: 0, workers: 2, overdue: 0 };
});

function facts(
  scheduledJobs: InstallationHealthScheduledJobs | null | undefined,
  queues: Array<InstallationHealthQueue> = ALL_WORKED,
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues,
    version: {
      current: "14.0.108",
      latest: "14.0.108",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    scheduledJobs,
  };
}

function verdictOf(jobs: Array<ScheduledJob>): InstallationHealthScheduledJobs {
  return ScheduledJobsHealthUtil.getVerdict({
    jobs,
    recordsSince: LONG_AGO,
    now: NOW,
  });
}

function findingsOf(
  jobs: Array<ScheduledJob>,
  queues?: Array<InstallationHealthQueue>,
): Array<InstallationHealthFinding> {
  return InstallationHealthUtil.evaluate(facts(verdictOf(jobs), queues));
}

function only(
  jobs: Array<ScheduledJob>,
  queues?: Array<InstallationHealthQueue>,
): InstallationHealthFinding {
  const findings: Array<InstallationHealthFinding> = findingsOf(jobs, queues);

  expect(findings).toHaveLength(1);

  return findings[0]!;
}

describe("a job that keeps failing", () => {
  test("is named by the doctor with its last error after its third failed run", () => {
    const finding: InstallationHealthFinding = only([
      job({ name: "DataRetention:DeleteOldLogs", record: record(failing(3)) }),
      job(),
    ]);

    expect(finding.id).toBe(InstallationHealthFindingId.ScheduledJobFailing);
    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.title).toBe("Scheduled jobs");
    expect(finding.sentence).toBe(
      "The scheduled job DataRetention:DeleteOldLogs failed its last 3 runs. The last error: connect ECONNREFUSED 10.0.0.4:5432",
    );
    expect(finding.fix).toBe(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ScheduledJobFailing]
        .fix,
    );
    expect(finding.adminPath).toBe(
      INSTALLATION_HEALTH_ADMIN_PATHS.scheduledJobs,
    );
    expect(finding.guidePath).toBe(INSTALLATION_HEALTH_GUIDES.scheduledJobs);
    expect(finding.plurals?.["runs"]?.count).toBe(3);
  });

  test("is something to fix when it pages, escalates or checks heartbeats", () => {
    expect(
      only([
        job({
          name: "IncidentOnCallDutyPolicyExecutionLog:ExecutePendingExecutions",
          queue: "WorkerCritical",
          isCritical: true,
          record: record(failing(7)),
        }),
      ]).level,
    ).toBe(InstallationHealthLevel.Fix);
  });

  test("with others, is one finding naming them all, the critical and the most failed first", () => {
    const finding: InstallationHealthFinding = only([
      job({ name: "A:Few", record: record({ ...failing(3), error: "few" }) }),
      job({
        name: "B:Many",
        record: record({ ...failing(40), error: "many" }),
      }),
      job({
        name: "C:Critical",
        isCritical: true,
        record: record({ ...failing(3), error: "  timeout  " }),
      }),
    ]);

    expect(finding.level).toBe(InstallationHealthLevel.Fix);
    expect(finding.sentence).toBe(
      "3 scheduled jobs keep failing: C:Critical, B:Many, A:Few. C:Critical failed its last 3 runs, the last with: timeout",
    );
  });

  test("names at most eight jobs; the page lists them all", () => {
    const jobs: Array<ScheduledJob> = Array.from(
      { length: SCHEDULED_JOB_FINDING_MAX_NAMES + 2 },
      (_: unknown, index: number): ScheduledJob => {
        return job({ name: `Job:${index}`, record: record(failing(3)) });
      },
    );

    expect(only(jobs).values["names"]).toBe(
      "Job:0, Job:1, Job:2, Job:3, Job:4, Job:5, Job:6, Job:7, …",
    );
  });
});

describe("a job that has not run for three of its intervals", () => {
  test("is named by the doctor, with since when", () => {
    const finding: InstallationHealthFinding = only([
      job({
        name: "Certificates:Renew",
        schedule: "0 * * * *",
        intervalMs: 60 * MINUTE,
        record: record({ attemptedAt: minutesAgo(200) }),
      }),
      job(),
    ]);

    expect(finding.id).toBe(InstallationHealthFindingId.ScheduledJobNotRunning);
    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.times).toEqual({ time: minutesAgo(200) });
    expect(finding.sentence).toBe(
      "The scheduled job Certificates:Renew has not run since 2026-12-04 08:40 UTC: three of its intervals have passed without a run.",
    );
    expect(finding.fix).toBe(
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.ScheduledJobNotRunning
      ].fix,
    );
  });

  test("with others, is one finding counting them; critical makes it something to fix", () => {
    const finding: InstallationHealthFinding = only([
      job({
        name: "A:Stopped",
        record: record({ attemptedAt: minutesAgo(30) }),
      }),
      job({
        name: "B:Heartbeat",
        isCritical: true,
        queue: "WorkerCritical",
        record: record({ attemptedAt: minutesAgo(10) }),
      }),
    ]);

    expect(finding.level).toBe(InstallationHealthLevel.Fix);
    expect(finding.sentence).toBe(
      "2 scheduled jobs have not run for three of their intervals or more: B:Heartbeat, A:Stopped.",
    );
  });

  test("on a queue no server works is left to that queue's finding", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf(
      [
        job({
          name: "Heartbeat",
          queue: "WorkerCritical",
          isCritical: true,
          record: record({ attemptedAt: minutesAgo(30) }),
        }),
      ],
      ALL_WORKED.map(
        (queue: InstallationHealthQueue): InstallationHealthQueue => {
          return queue.name === "WorkerCritical"
            ? { ...queue, workers: 0 }
            : queue;
        },
      ),
    );

    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual([InstallationHealthFindingId.NoQueueWorkers]);
  });

  test("on a queue whose scheduled jobs are late is left to that queue's finding", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf(
      [job({ name: "Late", record: record({ attemptedAt: minutesAgo(30) }) })],
      ALL_WORKED.map(
        (queue: InstallationHealthQueue): InstallationHealthQueue => {
          return queue.name === "Worker" ? { ...queue, overdue: 6 } : queue;
        },
      ),
    );

    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual([InstallationHealthFindingId.ScheduledJobsOverdue]);
  });
});

describe("a job skipped three times in a row", () => {
  test("is worth a look, with what to do about a run that takes too long", () => {
    const finding: InstallationHealthFinding = only([
      job({
        name: "Telemetry:Compact",
        record: record({
          outcome: ScheduledJobOutcome.Skipped,
          skipsInARow: 4,
        }),
      }),
    ]);

    expect(finding.id).toBe(InstallationHealthFindingId.ScheduledJobSkipped);
    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.sentence).toBe(
      "The scheduled job Telemetry:Compact was skipped its last 4 runs because its previous run was still going, so it runs less often than its schedule says.",
    );
    expect(finding.fix).toBe(
      INSTALLATION_HEALTH_SCHEDULED_JOB_SKIPPED_WORDS.fix,
    );
  });

  test("is said beside the jobs that fail", () => {
    expect(
      findingsOf([
        job({ name: "A", record: record(failing(3)) }),
        job({
          name: "B",
          record: record({
            outcome: ScheduledJobOutcome.Skipped,
            skipsInARow: 3,
          }),
        }),
        job({
          name: "C",
          record: record({
            outcome: ScheduledJobOutcome.Skipped,
            skipsInARow: 5,
          }),
        }),
      ]).map((finding: InstallationHealthFinding): string => {
        return finding.sentence;
      }),
    ).toEqual([
      "The scheduled job A failed its last 3 runs. The last error: connect ECONNREFUSED 10.0.0.4:5432",
      "2 scheduled jobs were skipped their last runs because their previous run was still going, so they run less often than their schedules say: C, B.",
    ]);
  });
});

describe("the check", () => {
  test("is listed when the records were read, and says nothing of jobs that run, nor of one too new to judge", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts(
        ScheduledJobsHealthUtil.getVerdict({
          jobs: [job(), job({ name: "New", record: null })],
          recordsSince: minutesAgo(2),
          now: NOW,
        }),
      ),
      addressProof: null,
      checkedAt: NOW.toISOString(),
    });

    expect(answer.findings).toEqual([]);
    expect(answer.checked).toContain(InstallationHealthCheck.ScheduledJobs);
  });

  test("is not listed when the records could not be read, nor by a reader that does not ask", () => {
    for (const scheduledJobs of [null, undefined]) {
      const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer(
        {
          facts: facts(scheduledJobs),
          addressProof: null,
          checkedAt: NOW.toISOString(),
        },
      );

      expect(answer.findings).toEqual([]);
      expect(answer.checked).not.toContain(
        InstallationHealthCheck.ScheduledJobs,
      );
    }
  });
});

describe("the guide", () => {
  // A Markdown heading: one to six #, then a space.
  const HEADING: RegExp = /^#{1,6} /;

  test("is a heading of the English docs page it names, which every edition serves", () => {
    const [page, anchor] = INSTALLATION_HEALTH_GUIDES.scheduledJobs
      .replace("/docs/", "")
      .split("#") as [string, string];
    const markdown: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../App/FeatureSet/Docs/Content/en",
        `${page}.md`,
      ),
      "utf8",
    );
    const anchors: Array<string> = markdown
      .split("\n")
      .filter((line: string): boolean => {
        return HEADING.test(line);
      })
      .map((line: string): string => {
        return slugifyMarkdownHeading(line.replace(HEADING, ""));
      });

    expect(anchors).toContain(anchor);
  });
});
