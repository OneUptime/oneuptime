import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_GUIDES,
  InstallationHealthCheck,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import QueueJobFailuresHealthUtil, {
  INSTALLATION_HEALTH_BACKGROUND_JOBS_FAILING_WORDS,
  INSTALLATION_HEALTH_QUEUE_JOB_FAILURES,
  InstallationHealthQueueFailures,
  QUEUE_JOB_FAILURES_FAILING_COUNT,
  QUEUE_JOB_NAME_MAX_LENGTH,
  QueueJobFailureGroup,
} from "../../../Types/InstallationHealth/QueueJobFailuresHealth";
import { InstallationHealthQueue } from "../../../Types/InstallationHealth/QueueWorkersHealth";
import { slugifyMarkdownHeading } from "../../../Server/Types/MarkdownSlugify";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * #12932: which background jobs keep failing, on every edition, counted by
 * job name - the jobs that remove themselves when done too - instead of
 * the failed jobs a queue keeps, however old. The doctor names a queue
 * with ten failures or more in the last 15 minutes, with the job that
 * failed last and why; the Enterprise queue pages call a queue failing by
 * the same rule, and link where each edition has a page.
 */

const NONE: InstallationHealthQueueFailures = {
  lastFifteenMinutes: 0,
  lastHour: 0,
  lastAt: null,
  job: null,
  reason: null,
};

function failures(
  lastFifteenMinutes: number,
  overrides: Partial<InstallationHealthQueueFailures> = {},
): InstallationHealthQueueFailures {
  return {
    lastFifteenMinutes,
    lastHour: lastFifteenMinutes + 2,
    lastAt: "2026-12-04T12:39:41.000Z",
    job: "Incident:SendNotificationToSubscribers",
    reason: "SMTP connection refused",
    ...overrides,
  };
}

function queue(
  name: string,
  queueFailures: InstallationHealthQueueFailures | null | undefined,
  waiting: number = 0,
): InstallationHealthQueue {
  return {
    name,
    waiting,
    workers: 2,
    overdue: 0,
    ...(queueFailures !== undefined ? { failures: queueFailures } : {}),
  };
}

function facts(
  queues: Array<InstallationHealthQueue>,
  overrides: Partial<InstallationHealthFacts> = {},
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
    ...overrides,
  };
}

function group(
  overrides: Partial<QueueJobFailureGroup> = {},
): QueueJobFailureGroup {
  return {
    queue: "WorkerNotifications",
    job: "Incident:SendNotificationToSubscribers",
    lastHour: 4,
    lastFifteenMinutes: 1,
    firstAt: "2026-12-04T11:50:00.000Z",
    lastAt: "2026-12-04T12:30:00.000Z",
    reason: "SMTP connection refused",
    ...overrides,
  };
}

describe("a job's name", () => {
  test("is counted with each id in it written <id>, so a job named after what it works on is one job", () => {
    expect(
      QueueJobFailuresHealthUtil.getJobGroupName(
        "workflow-5f2b8c1e-9a4d-4e2b-8c3f-1a2b3c4d5e6f",
      ),
    ).toBe("workflow-<id>");
    expect(
      QueueJobFailuresHealthUtil.getJobGroupName(
        "network-site-rollup-1733313600000",
      ),
    ).toBe("network-site-rollup-<id>");
    expect(
      QueueJobFailuresHealthUtil.getJobGroupName(
        "Incident:SendNotificationToSubscribers",
      ),
    ).toBe("Incident:SendNotificationToSubscribers");
    expect(QueueJobFailuresHealthUtil.getJobGroupName("")).toBe("unknown");
    expect(QueueJobFailuresHealthUtil.getJobGroupName(undefined)).toBe(
      "unknown",
    );
    expect(
      QueueJobFailuresHealthUtil.getJobGroupName("Job:".repeat(60)),
    ).toHaveLength(QUEUE_JOB_NAME_MAX_LENGTH);
  });
});

describe("the jobs that failed in the last hour", () => {
  test("come the most failing now first, then the most in the hour, then the latest", () => {
    const sorted: Array<QueueJobFailureGroup> =
      QueueJobFailuresHealthUtil.sortJobs([
        group({ job: "A", lastFifteenMinutes: 0, lastHour: 9 }),
        group({ job: "B", lastFifteenMinutes: 3, lastHour: 3 }),
        group({
          job: "C",
          lastFifteenMinutes: 0,
          lastHour: 9,
          lastAt: "2026-12-04T12:35:00.000Z",
        }),
      ]);

    expect(
      sorted.map((job: QueueJobFailureGroup): string => {
        return job.job;
      }),
    ).toEqual(["B", "C", "A"]);
  });

  test("give each queue its counts and its latest failure, and a quiet queue zero", () => {
    const jobs: Array<QueueJobFailureGroup> = [
      group({ job: "A", lastFifteenMinutes: 6, lastHour: 8 }),
      group({
        job: "B",
        lastFifteenMinutes: 5,
        lastHour: 5,
        lastAt: "2026-12-04T12:39:00.000Z",
        reason: "Webhook answered 500",
      }),
      group({ queue: "Worker", job: "C", lastFifteenMinutes: 1 }),
    ];

    expect(
      QueueJobFailuresHealthUtil.summarizeQueue(jobs, "WorkerNotifications"),
    ).toEqual({
      lastFifteenMinutes: 11,
      lastHour: 13,
      lastAt: "2026-12-04T12:39:00.000Z",
      job: "B",
      reason: "Webhook answered 500",
    });
    expect(
      QueueJobFailuresHealthUtil.summarizeQueue(jobs, "Telemetry"),
    ).toEqual(NONE);
  });

  test("are read from the server's JSON, and what is not a count is none", () => {
    expect(
      QueueJobFailuresHealthUtil.toQueueFailures({
        lastFifteenMinutes: "12",
        lastHour: 20,
        lastAt: "2026-12-04T12:39:41.000Z",
        job: "Incident:SendNotificationToSubscribers",
        reason: "",
      }),
    ).toEqual({
      lastFifteenMinutes: 12,
      lastHour: 20,
      lastAt: "2026-12-04T12:39:41.000Z",
      job: "Incident:SendNotificationToSubscribers",
      reason: null,
    });
    expect(QueueJobFailuresHealthUtil.toQueueFailures(null)).toBeNull();
    expect(QueueJobFailuresHealthUtil.toQueueFailures([1])).toBeNull();
  });
});

describe("a queue failing now", () => {
  test("has ten failures or more in the last 15 minutes", () => {
    expect(QUEUE_JOB_FAILURES_FAILING_COUNT).toBe(10);
    expect(QueueJobFailuresHealthUtil.isFailingNow(failures(10))).toBe(true);
    expect(QueueJobFailuresHealthUtil.isFailingNow(failures(9))).toBe(false);
    expect(QueueJobFailuresHealthUtil.isFailingNow(null)).toBe(false);
  });

  test("on the Enterprise pages is judged by its failures now: a failed job kept from last week does not make it red", () => {
    // Its only failed job is a week old: none failed in the hour.
    expect(
      QueueJobFailuresHealthUtil.isQueueFailing({
        recentFailures: NONE,
        failedJobsKept: 1,
      }),
    ).toBe(false);
    // Failed jobs that removed themselves when done still count.
    expect(
      QueueJobFailuresHealthUtil.isQueueFailing({
        recentFailures: failures(12),
        failedJobsKept: 0,
      }),
    ).toBe(true);
    // Its failures could not be read: by the failed jobs it keeps, never healthy unread.
    expect(
      QueueJobFailuresHealthUtil.isQueueFailing({
        recentFailures: null,
        failedJobsKept: 3,
      }),
    ).toBe(true);
    expect(
      QueueJobFailuresHealthUtil.isQueueFailing({
        recentFailures: undefined,
        failedJobsKept: 0,
      }),
    ).toBe(false);
  });
});

describe("the doctor's finding", () => {
  test("names the queue, its failures in the last 15 minutes, the job that failed last and why", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts([
          queue("WorkerNotifications", failures(12)),
          queue("Worker", NONE),
        ]),
      );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      id: InstallationHealthFindingId.BackgroundJobsFailing,
      level: InstallationHealthLevel.Warn,
      words: INSTALLATION_HEALTH_BACKGROUND_JOBS_FAILING_WORDS.one,
      sentence:
        "12 jobs failed in the WorkerNotifications queue in the last 15 minutes. The latest, Incident:SendNotificationToSubscribers, failed with: SMTP connection refused",
      guidePath: INSTALLATION_HEALTH_GUIDES.backgroundJobsFailing,
      // Where the server did not say its edition, the queues page as before.
      adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.queues,
    });
    expect(findings[0]?.plurals?.["failures"]).toEqual({
      count: 12,
      ...INSTALLATION_HEALTH_QUEUE_JOB_FAILURES,
    });
  });

  test("names the other queues failing now too, the worst first", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts([
          queue("Worker", failures(10, { job: "Billing:Report" })),
          queue("WorkerNotifications", failures(40)),
          queue("Workflow", failures(11)),
        ]),
      );

    expect(findings).toHaveLength(1);
    expect(findings[0]?.words).toBe(
      INSTALLATION_HEALTH_BACKGROUND_JOBS_FAILING_WORDS.several,
    );
    expect(findings[0]?.sentence).toBe(
      "40 jobs failed in the WorkerNotifications queue in the last 15 minutes, and jobs keep failing in Workflow, Worker too. The latest, Incident:SendNotificationToSubscribers, failed with: SMTP connection refused",
    );
  });

  test("says nothing of fewer than ten failures, of failures not read, or of a reader that does not count them", () => {
    expect(
      InstallationHealthUtil.evaluate(
        facts([queue("WorkerNotifications", failures(9))]),
      ),
    ).toEqual([]);
    expect(
      InstallationHealthUtil.evaluate(
        facts([queue("WorkerNotifications", null)]),
      ),
    ).toEqual([]);
    expect(
      InstallationHealthUtil.evaluate(
        facts([queue("WorkerNotifications", undefined)]),
      ),
    ).toEqual([]);
  });

  test("lists the failures as checked only when every queue's were read", () => {
    const checked: (queues: Array<InstallationHealthQueue>) => boolean = (
      queues: Array<InstallationHealthQueue>,
    ): boolean => {
      return InstallationHealthUtil.getChecked(facts(queues)).includes(
        InstallationHealthCheck.QueueJobFailures,
      );
    };

    expect(checked([queue("Worker", NONE), queue("Telemetry", NONE)])).toBe(
      true,
    );
    expect(checked([queue("Worker", NONE), queue("Telemetry", null)])).toBe(
      false,
    );
    expect(checked([queue("Worker", undefined)])).toBe(false);
    expect(checked([])).toBe(false);
  });
});

describe("the queues' findings link to a page the edition has", () => {
  test("on the Community Edition: the failing jobs to Background Queues, which lists them, a backlog to Capacity", () => {
    const community: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts(
          [
            queue("WorkerNotifications", failures(12)),
            queue("Worker", NONE, 5000),
          ],
          { isEnterpriseEdition: false },
        ),
      );

    expect(
      community.map(
        (finding: InstallationHealthFinding): [string, string | null] => {
          return [finding.id, finding.adminPath];
        },
      ),
    ).toEqual([
      [InstallationHealthFindingId.QueueBacklog, "/admin/health/capacity"],
      [
        InstallationHealthFindingId.BackgroundJobsFailing,
        "/admin/health/queues",
      ],
    ]);
  });

  test("on the Enterprise Edition: both to Background Queues", () => {
    const enterprise: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts(
          [
            queue("WorkerNotifications", failures(12)),
            queue("Worker", NONE, 5000),
          ],
          { isEnterpriseEdition: true },
        ),
      );

    expect(
      enterprise.map((finding: InstallationHealthFinding): string | null => {
        return finding.adminPath;
      }),
    ).toEqual(["/admin/health/queues", "/admin/health/queues"]);
  });

  test("the guide is a heading of the English docs page it names, which every edition serves", () => {
    // A Markdown heading: one to six #, then a space.
    const HEADING: RegExp = /^#{1,6} /;
    const [page, anchor] = INSTALLATION_HEALTH_GUIDES.backgroundJobsFailing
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
