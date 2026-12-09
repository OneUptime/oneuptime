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
  QUEUE_BACKLOG_LIMIT,
} from "../../../Types/InstallationHealth/InstallationHealth";
import QueueWorkersHealthUtil, {
  INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX,
  INSTALLATION_HEALTH_NO_QUEUE_WORKERS_WORDS,
  INSTALLATION_HEALTH_OWN_CHECKS_CAPACITY_WORDS,
  INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX,
  InstallationHealthQueue,
  InstallationHealthQueueWorkers,
  OWN_CHECKS_LATE_AFTER_MS,
} from "../../../Types/InstallationHealth/QueueWorkersHealth";
import { slugifyMarkdownHeading } from "../../../Server/Types/MarkdownSlugify";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * #12927: WHETHER A SERVER WORKS THE QUEUES, AS RULES.
 *
 * With no worker, BullMQ never moves a scheduled job's run to the wait
 * list, so the queues of on-call paging and notifications show nothing
 * waiting while nothing runs. OneUptime Health says so from the workers
 * each queue has, never from what waits; says when a queue's scheduled
 * jobs are late though a worker may be connected; and says when
 * OneUptime's own checks have not run for 15 minutes.
 */

const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

// Every queue worked, nothing late.
const ALL_WORKED: Array<InstallationHealthQueue> = [
  "Workflow",
  "Worker",
  "WorkerCritical",
  "WorkerNotifications",
  "Telemetry",
  "MonitorIngest",
  "RecordCreatedFollowUp",
].map((name: string): InstallationHealthQueue => {
  return { name, waiting: 0, workers: 2, overdue: 0 };
});

function facts(
  overrides: Partial<InstallationHealthFacts> = {},
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: ALL_WORKED,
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

// The queues, with these ones' facts replaced.
function queuesWith(
  changed: Record<string, Partial<InstallationHealthQueue>>,
): Array<InstallationHealthQueue> {
  return ALL_WORKED.map(
    (queue: InstallationHealthQueue): InstallationHealthQueue => {
      return { ...queue, ...(changed[queue.name] || {}) };
    },
  );
}

function queueWorkers(
  overrides: Partial<InstallationHealthQueueWorkers> = {},
): InstallationHealthQueueWorkers {
  return {
    installKind: ServerInstallKind.Unknown,
    queuesWorkedHere: [],
    workerDeployment: null,
    hasTelemetryWriters: false,
    ...overrides,
  };
}

// The critical queues, as the chart's app and worker pods leave them to the critical workers (WORKER_QUEUES=-critical, #12914).
const CRITICAL_QUEUES: Array<string> = [
  "WorkerCritical",
  "MonitorIngest",
  "TelemetryMonitorEvaluation",
  "RecordCreatedFollowUp",
];

function only(
  findingsFacts: InstallationHealthFacts,
): InstallationHealthFinding {
  const findings: Array<InstallationHealthFinding> =
    InstallationHealthUtil.evaluate(findingsFacts);

  expect(findings).toHaveLength(1);

  return findings[0]!;
}

describe("a queue no server takes jobs from", () => {
  test("a cron queue with nothing waiting, scheduled jobs overdue and no worker is something to fix, naming it", () => {
    const finding: InstallationHealthFinding = only(
      facts({
        queues: queuesWith({
          WorkerCritical: { waiting: 0, workers: 0, overdue: 18 },
        }),
      }),
    );

    expect(finding.id).toBe(InstallationHealthFindingId.NoQueueWorkers);
    expect(finding.level).toBe(InstallationHealthLevel.Fix);
    expect(finding.title).toBe("Queue workers");
    expect(finding.sentence).toBe(
      "No server takes jobs from these queues: WorkerCritical. On-call paging, escalations and heartbeat checks are not running.",
    );
    expect(finding.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.queues);
    expect(finding.guidePath).toBe(INSTALLATION_HEALTH_GUIDES.queueWorkers);
  });

  test("with every consumer stopped, one finding names every queue, paging first", () => {
    const finding: InstallationHealthFinding = only(
      facts({
        queues: ALL_WORKED.map(
          (queue: InstallationHealthQueue): InstallationHealthQueue => {
            return { ...queue, workers: 0 };
          },
        ),
      }),
    );

    expect(finding.level).toBe(InstallationHealthLevel.Fix);
    expect(finding.values["queues"]).toBe(
      "WorkerCritical, WorkerNotifications, Worker, RecordCreatedFollowUp, MonitorIngest, Workflow, Telemetry",
    );
  });

  test("notifications alone are something to fix too, in their own words", () => {
    const finding: InstallationHealthFinding = only(
      facts({
        queues: queuesWith({ WorkerNotifications: { workers: 0 } }),
      }),
    );

    expect(finding.level).toBe(InstallationHealthLevel.Fix);
    expect(finding.words).toBe(
      INSTALLATION_HEALTH_NO_QUEUE_WORKERS_WORDS.notifications,
    );
  });

  test("any other queue is worth a look", () => {
    const finding: InstallationHealthFinding = only(
      facts({ queues: queuesWith({ Workflow: { workers: 0 } }) }),
    );

    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.sentence).toBe(
      "No server takes jobs from these queues: Workflow. Their jobs wait, and none runs.",
    );
  });

  test("is never read from what waits: a backlog with workers is a backlog, a queue without is named once", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts({
          queues: queuesWith({
            MonitorIngest: { waiting: QUEUE_BACKLOG_LIMIT + 500, workers: 0 },
          }),
        }),
      );

    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual([InstallationHealthFindingId.NoQueueWorkers]);
  });

  test("a role-split install, whose answering server works no queue while the worker tier does, has nothing to say", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts({
        queueWorkers: queueWorkers({
          installKind: ServerInstallKind.Kubernetes,
          queuesWorkedHere: [],
          workerDeployment: "oneuptime-worker",
        }),
      }),
      addressProof: null,
      checkedAt: NOW.toISOString(),
    });

    expect(answer.findings).toEqual([]);
    expect(answer.checked).toContain(InstallationHealthCheck.QueueWorkers);
  });

  test("where the workers could not be counted, no queue is said to have none, and the queues are not checked", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts({
        queues: ALL_WORKED.map(
          (queue: InstallationHealthQueue): InstallationHealthQueue => {
            return { ...queue, workers: null };
          },
        ),
      }),
      addressProof: null,
      checkedAt: NOW.toISOString(),
    });

    expect(answer.findings).toEqual([]);
    expect(answer.checked).not.toContain(InstallationHealthCheck.QueueWorkers);
    // Every other check is still listed.
    expect(answer.checked).toContain(InstallationHealthCheck.Queues);
  });

  test("a server that read no queue, or an older reader, has not checked them", () => {
    expect(QueueWorkersHealthUtil.isChecked([])).toBe(false);
    expect(
      QueueWorkersHealthUtil.isChecked([{ name: "Worker", waiting: 0 }]),
    ).toBe(false);
    expect(
      QueueWorkersHealthUtil.isChecked([
        { name: "Worker", waiting: 0, workers: 1, overdue: null },
      ]),
    ).toBe(false);
    expect(QueueWorkersHealthUtil.isChecked(ALL_WORKED)).toBe(true);
  });
});

describe("its fix, for the install", () => {
  const fixOf: (
    workers: InstallationHealthQueueWorkers | undefined,
  ) => InstallationHealthFinding = (
    workers: InstallationHealthQueueWorkers | undefined,
  ): InstallationHealthFinding => {
    return only(
      facts({
        queues: queuesWith({ WorkerCritical: { workers: 0 } }),
        queueWorkers: workers,
      }),
    );
  };

  test("on Docker Compose names COMPOSE_PROFILES and DISABLE_QUEUE_WORKERS", () => {
    const finding: InstallationHealthFinding = fixOf(
      queueWorkers({ installKind: ServerInstallKind.DockerCompose }),
    );

    expect(finding.fix).toBe(
      INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.dockerCompose,
    );
    expect(finding.fixSentence).toContain("COMPOSE_PROFILES=worker");
    expect(finding.fixSentence).toContain("DISABLE_QUEUE_WORKERS=false");
    expect(finding.fixSentence).toContain("npm start");
  });

  test("on Kubernetes names the worker deployment", () => {
    const finding: InstallationHealthFinding = fixOf(
      queueWorkers({
        installKind: ServerInstallKind.Kubernetes,
        workerDeployment: "oneuptime-worker",
      }),
    );

    expect(finding.fixSentence).toBe(
      "The worker pods work the queues here (worker.enabled), and none of them takes jobs. See why with kubectl get pods -l app=oneuptime-worker and kubectl logs deploy/oneuptime-worker.",
    );
  });

  test("on Kubernetes, without the deployment's name, says where the release goes", () => {
    expect(
      fixOf(queueWorkers({ installKind: ServerInstallKind.Kubernetes }))
        .fixSentence,
    ).toContain("kubectl get pods -l app=<release>-worker");
  });

  test("when the answering server built a worker for the queue, its own is the one not connected", () => {
    const finding: InstallationHealthFinding = fixOf(
      queueWorkers({
        installKind: ServerInstallKind.DockerCompose,
        queuesWorkedHere: ["Worker", "WorkerCritical"],
      }),
    );

    expect(finding.fix).toBe(
      INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.worksHere,
    );
  });

  test("names each way while the server cannot tell how it was installed", () => {
    expect(fixOf(queueWorkers()).fix).toBe(
      INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.unknown,
    );
    // A reader that does not say who works the queues: the catalogue's fix.
    expect(fixOf(undefined).fix).toBe(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.NoQueueWorkers].fix,
    );
  });

  describe("when the queues are the ones the install leaves to critical workers (#12914)", () => {
    const criticalFixOf: (
      workers: Partial<InstallationHealthQueueWorkers>,
      without?: Array<string>,
    ) => InstallationHealthFinding = (
      workers: Partial<InstallationHealthQueueWorkers>,
      without: Array<string> = ["WorkerCritical", "MonitorIngest"],
    ): InstallationHealthFinding => {
      const changed: Record<string, Partial<InstallationHealthQueue>> = {};

      for (const name of without) {
        changed[name] = { workers: 0 };
      }

      return only(
        facts({
          queues: queuesWith(changed),
          queueWorkers: queueWorkers({
            criticalWorkerQueues: CRITICAL_QUEUES,
            ...workers,
          }),
        }),
      );
    };

    test("on Kubernetes names the critical worker deployment, not the workers'", () => {
      const finding: InstallationHealthFinding = criticalFixOf({
        installKind: ServerInstallKind.Kubernetes,
        workerDeployment: "oneuptime-worker",
        criticalWorkerDeployment: "oneuptime-critical-worker",
      });

      expect(finding.id).toBe(InstallationHealthFindingId.NoQueueWorkers);
      expect(finding.level).toBe(InstallationHealthLevel.Fix);
      expect(finding.fixSentence).toBe(
        "The critical worker pods work these queues here (criticalWorker.enabled), and none of them takes jobs. See why with kubectl get pods -l app=oneuptime-critical-worker and kubectl logs deploy/oneuptime-critical-worker.",
      );
      expect(
        criticalFixOf({ installKind: ServerInstallKind.Kubernetes })
          .fixSentence,
      ).toContain("kubectl get pods -l app=<release>-critical-worker");
    });

    test("on Docker Compose names the critical-worker profile and its log", () => {
      const finding: InstallationHealthFinding = criticalFixOf({
        installKind: ServerInstallKind.DockerCompose,
      });

      expect(finding.fix).toBe(
        INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.criticalWorkersOnDockerCompose,
      );
      expect(finding.fixSentence).toContain("COMPOSE_PROFILES");
      expect(finding.fixSentence).toContain(
        "npm run logs --services=critical-worker",
      );
      expect(finding.fixSentence).not.toMatch(/kubectl|Helm|criticalWorker\./);
    });

    test("names each way while the server cannot tell how it was installed", () => {
      expect(criticalFixOf({}).fix).toBe(
        INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.criticalWorkers,
      );
    });

    test("a queue the critical workers do not take among them is the workers' to fix, and so is every queue on an install without critical workers", () => {
      expect(
        criticalFixOf(
          {
            installKind: ServerInstallKind.Kubernetes,
            workerDeployment: "oneuptime-worker",
          },
          ["WorkerCritical", "Worker"],
        ).fix,
      ).toBe(INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.kubernetes);
      expect(
        criticalFixOf({
          installKind: ServerInstallKind.Kubernetes,
          criticalWorkerQueues: [],
        }).fix,
      ).toBe(INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.kubernetes);
    });

    test("a critical worker that answers, and built a worker for the queue, is the one not connected", () => {
      expect(
        criticalFixOf({
          installKind: ServerInstallKind.Kubernetes,
          queuesWorkedHere: CRITICAL_QUEUES,
        }).fix,
      ).toBe(INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.worksHere);
    });
  });

  test("every fix uses only the values the finding carries", () => {
    for (const fix of Object.values(INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX)) {
      for (const placeholder of getTemplatePlaceholders(fix)) {
        expect([
          "queues",
          "workerDeployment",
          "criticalWorkerDeployment",
        ]).toContain(placeholder);
      }

      expect(fix.endsWith(".")).toBe(true);
    }
  });
});

describe("scheduled jobs overdue", () => {
  test("in a queue a server is connected to are worth a look, the most overdue named", () => {
    const finding: InstallationHealthFinding = only(
      facts({
        queues: queuesWith({
          Worker: { overdue: 3 },
          WorkerCritical: { overdue: 12 },
        }),
      }),
    );

    expect(finding.id).toBe(InstallationHealthFindingId.ScheduledJobsOverdue);
    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.sentence).toBe(
      "The WorkerCritical queue has 12 scheduled jobs due more than five minutes ago, so no server is taking its jobs.",
    );
    expect(finding.plurals?.["jobs"]?.count).toBe(12);
  });

  test("one job reads as one", () => {
    expect(
      only(facts({ queues: queuesWith({ Worker: { overdue: 1 } }) })).sentence,
    ).toBe(
      "The Worker queue has 1 scheduled job due more than five minutes ago, so no server is taking its jobs.",
    );
  });

  test("are named where the workers could not be counted too", () => {
    expect(
      only(
        facts({
          queues: queuesWith({ WorkerCritical: { workers: null, overdue: 4 } }),
        }),
      ).id,
    ).toBe(InstallationHealthFindingId.ScheduledJobsOverdue);
  });
});

describe("a backlog's fix", () => {
  const backlogOf: (
    queueName: string,
    workers: InstallationHealthQueueWorkers | undefined,
  ) => InstallationHealthFinding = (
    queueName: string,
    workers: InstallationHealthQueueWorkers | undefined,
  ): InstallationHealthFinding => {
    return only(
      facts({
        queues: queuesWith({
          [queueName]: { waiting: QUEUE_BACKLOG_LIMIT + 1 },
        }),
        queueWorkers: workers,
      }),
    );
  };

  test("names who drains the queue, with a guide every edition can open", () => {
    const here: InstallationHealthFinding = backlogOf(
      "MonitorIngest",
      queueWorkers({ queuesWorkedHere: ["MonitorIngest"] }),
    );

    expect(here.id).toBe(InstallationHealthFindingId.QueueBacklog);
    expect(here.fix).toBe(INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.worksHere);
    expect(here.guidePath).toBe(INSTALLATION_HEALTH_GUIDES.queueWorkers);

    expect(backlogOf("MonitorIngest", queueWorkers()).fix).toBe(
      INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.workerTier,
    );
    expect(
      backlogOf("Telemetry", queueWorkers({ hasTelemetryWriters: true })).fix,
    ).toBe(INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.telemetryWriters);
    expect(backlogOf("MonitorIngest", undefined).fix).toBe(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.QueueBacklog].fix,
    );
  });

  test("of a critical queue the install leaves to critical workers names theirs, and of the rest the workers' (#12914)", () => {
    const withCriticalWorkers: InstallationHealthQueueWorkers = queueWorkers({
      criticalWorkerQueues: CRITICAL_QUEUES,
    });

    expect(backlogOf("MonitorIngest", withCriticalWorkers).fix).toBe(
      INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.criticalWorkers,
    );
    expect(backlogOf("WorkerCritical", withCriticalWorkers).fix).toBe(
      INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.criticalWorkers,
    );
    expect(backlogOf("Worker", withCriticalWorkers).fix).toBe(
      INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.workerTier,
    );
    expect(backlogOf("WorkerNotifications", withCriticalWorkers).fix).toBe(
      INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.workerTier,
    );
    expect(INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.criticalWorkers).toContain(
      "CRITICAL_WORKER_REPLICAS",
    );
    expect(INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.criticalWorkers).toContain(
      "criticalWorker.replicaCount",
    );
  });
});

describe("OneUptime's own checks", () => {
  const late: (minutes: number) => string = (minutes: number): string => {
    return new Date(NOW.getTime() - minutes * 60 * 1000).toISOString();
  };

  test("master admins' alerts not run for 15 minutes is something to fix, saying since when", () => {
    const finding: InstallationHealthFinding = only(
      facts({
        ownChecks: { alertsLateSince: late(16), capacityLateSince: late(40) },
      }),
    );

    expect(finding.id).toBe(InstallationHealthFindingId.OwnChecksNotRunning);
    expect(finding.level).toBe(InstallationHealthLevel.Fix);
    expect(finding.times).toEqual({ time: late(40) });
    expect(finding.sentence).toBe(
      "OneUptime's own background checks have not run since 2026-12-04 11:20 UTC, so no alert or capacity email can be sent.",
    );
  });

  test("the capacity check alone is said in its own words", () => {
    const finding: InstallationHealthFinding = only(
      facts({
        ownChecks: { alertsLateSince: null, capacityLateSince: late(20) },
      }),
    );

    expect(finding.words).toBe(INSTALLATION_HEALTH_OWN_CHECKS_CAPACITY_WORDS);
  });

  test("checks that ran in time, or could not be read, say nothing", () => {
    expect(
      InstallationHealthUtil.evaluate(
        facts({
          ownChecks: { alertsLateSince: null, capacityLateSince: null },
        }),
      ),
    ).toEqual([]);
    expect(
      InstallationHealthUtil.getAnswer({
        facts: facts({ ownChecks: null }),
        addressProof: null,
        checkedAt: NOW.toISOString(),
      }).checked,
    ).not.toContain(InstallationHealthCheck.OwnChecks);
  });

  test("are late from their last run, or, with none recorded, from when the server started", () => {
    const minutesAgo: (minutes: number) => Date = (minutes: number): Date => {
      return new Date(NOW.getTime() - minutes * 60 * 1000);
    };

    expect(
      QueueWorkersHealthUtil.getOwnChecks({
        alertsLastRunAt: minutesAgo(4),
        capacityLastRunAt: minutesAgo(16),
        watchingSince: minutesAgo(600),
        now: NOW,
      }),
    ).toEqual({
      alertsLateSince: null,
      capacityLateSince: minutesAgo(16).toISOString(),
    });

    // A server up for ten minutes, with no run recorded: not late yet.
    expect(
      QueueWorkersHealthUtil.getOwnChecks({
        alertsLastRunAt: null,
        capacityLastRunAt: null,
        watchingSince: minutesAgo(10),
        now: NOW,
      }),
    ).toEqual({ alertsLateSince: null, capacityLateSince: null });

    // Up for an hour with none: late since it started.
    expect(
      QueueWorkersHealthUtil.getOwnChecks({
        alertsLastRunAt: null,
        capacityLastRunAt: minutesAgo(1),
        watchingSince: minutesAgo(60),
        now: NOW,
      }),
    ).toEqual({
      alertsLateSince: minutesAgo(60).toISOString(),
      capacityLateSince: null,
    });

    expect(OWN_CHECKS_LATE_AFTER_MS).toBe(15 * 60 * 1000);
  });
});

describe("the guide", () => {
  // A Markdown heading: one to six #, then a space.
  const HEADING: RegExp = /^#{1,6} /;

  test("is a heading of the English docs page it names, which every edition serves", () => {
    const [page, anchor] = INSTALLATION_HEALTH_GUIDES.queueWorkers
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

describe("the answer", () => {
  test("reads back in a browser with the new checks", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts({
        queues: queuesWith({ WorkerCritical: { workers: 0 } }),
        ownChecks: { alertsLateSince: null, capacityLateSince: null },
      }),
      addressProof: null,
      checkedAt: NOW.toISOString(),
    });

    expect(answer.checked).toEqual(
      expect.arrayContaining([
        InstallationHealthCheck.QueueWorkers,
        InstallationHealthCheck.OwnChecks,
      ]),
    );

    const read: InstallationHealthAnswer | null =
      InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer)));

    expect(read).toEqual(answer);
  });
});
