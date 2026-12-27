import InstallationHealthUtil, {
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX,
  INSTALLATION_HEALTH_QUEUE_WAITED_WORDS,
  QueueWaitReading,
} from "../../../Types/InstallationHealth/QueueBacklog";
import InstanceCapacityUtil, {
  INSTANCE_CAPACITY_QUEUES,
  InstanceCapacityResult,
  InstanceCapacityState,
} from "../../../Types/InstanceCapacity/InstanceCapacity";
import {
  QUEUE_JOBS_SETTINGS,
  QUEUE_WAIT_DEFAULT_LIMIT,
  QUEUE_WAIT_FIX_AFTER_MS,
  QUEUE_WAIT_SECONDS,
  QueueJobsRunBy,
  QueueJobsSetting,
  getQueueJobsRunByOf,
  getQueueWaitLimit,
  readQueueJobsRunBy,
  readQueueJobsRunByValue,
} from "../../../Types/InstanceCapacity/QueueWait";
import {
  INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX as QUEUE_WORKERS_BACKLOG_FIX,
  InstallationHealthQueueWorkers,
} from "../../../Types/InstallationHealth/QueueWorkersHealth";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

const RUST_WORKERS_QUEUES_SOURCE: string = fs.readFileSync(
  path.resolve(
    __dirname,
    "../../../../../rust/crates/ou-workers/src/queues.rs",
  ),
  "utf8",
);
const CRITICAL_QUEUES_MATCH: RegExpMatchArray | null =
  RUST_WORKERS_QUEUES_SOURCE.match(
    /pub const fn is_critical\(self\) -> bool \{[\s\S]*?matches!\(\s*self,([\s\S]*?)\)/,
  );
const CRITICAL_WORKER_QUEUES: Array<string> = [
  ...(CRITICAL_QUEUES_MATCH?.[1] || "").matchAll(/Self::([A-Z]\w+)/g),
].map((match: RegExpMatchArray): string => {
  return match[1] as string;
});

/*
 * THE BACKGROUND JOBS, BY HOW LONG THEIR OLDEST JOB HAS WAITED (#12931).
 *
 * OneUptime Health's QueueBacklog finding counted jobs - more than a
 * thousand in one queue, the worst only - and its fix was the same on
 * every install. Its Capacity check measured how long the oldest job had
 * waited, in five queues, against ten minutes for all. Now both judge a
 * queue by its oldest job's wait against the queue's own limit
 * (QueueWait): paging and the probes' results at two minutes, subscriber
 * fan-outs at five, the rest at ten. The finding reads all thirteen
 * queues and lists every one behind, and both name the same setting for
 * more room, in this install's words.
 */

const MINUTE: number = 60 * 1000;

const ADMIN_LOCALES: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

// What a Docker Compose admin is never told, and a Kubernetes one never.
const HELM_ONLY: RegExp = /replicaCount|keda|Helm|helm|worker\.enabled/;
const COMPOSE_ONLY: RegExp = /config\.env|npm (run|start)|docker-compose/;
// A Docker Compose setting: one of config.env's.
const ENVIRONMENT_SETTING: RegExp = /^[A-Z][A-Z0-9_]*(=.*)?$/;

function facts(
  overrides: Partial<InstallationHealthFacts>,
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    version: {
      current: "18.4.0",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    ...overrides,
  };
}

function queueFindings(
  waits: Array<QueueWaitReading>,
  overrides: Partial<InstallationHealthFacts> = {},
): Array<InstallationHealthFinding> {
  return InstallationHealthUtil.queueFindings(
    facts({ queueWaits: waits, ...overrides }),
  );
}

function capacityOf(
  waits: Array<QueueWaitReading>,
  wasNearLimit: boolean = false,
): InstanceCapacityResult {
  return InstanceCapacityUtil.evaluateQueues({
    readings: waits,
    isTelemetryWriterShedding: false,
    wasNearLimit: wasNearLimit,
  });
}

describe("a queue is behind by how long its oldest job has waited, not by how many wait", () => {
  test("fifteen minutes with fifty waiting is a finding, with the count as context", () => {
    const findings: Array<InstallationHealthFinding> = queueFindings(
      [{ queue: "Runbook", oldestWaitingMs: 15 * MINUTE }],
      { queues: [{ name: "Runbook", waiting: 50 }] },
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]!.id).toBe(
      `${InstallationHealthFindingId.QueueBacklog}-Runbook`,
    );
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);
    expect(findings[0]!.words).toBe(
      INSTALLATION_HEALTH_QUEUE_WAITED_WORDS.withCount,
    );
    expect(findings[0]!.sentence).toBe(
      "The oldest job in the Runbook queue has waited 15 minutes (50 waiting), so the workers are behind.",
    );
  });

  test("fifteen hundred jobs that have each waited under a minute are none", () => {
    expect(
      queueFindings([{ queue: "Telemetry", oldestWaitingMs: 50 * 1000 }], {
        queues: [{ name: "Telemetry", waiting: 1500 }],
      }),
    ).toEqual([]);
  });

  test("a queue whose jobs could not be counted says how long alone", () => {
    expect(
      queueFindings([
        { queue: "Workflow", oldestWaitingMs: 3 * 60 * MINUTE },
      ])[0]!.sentence,
    ).toBe(
      "The oldest job in the Workflow queue has waited 3 hours, so the workers are behind.",
    );
  });

  test("past an hour it is something to fix", () => {
    expect(
      queueFindings([
        { queue: "Workflow", oldestWaitingMs: QUEUE_WAIT_FIX_AFTER_MS },
      ])[0]!.level,
    ).toBe(InstallationHealthLevel.Fix);
  });

  test("every queue behind is listed, the one furthest past its own limit first", () => {
    const findings: Array<InstallationHealthFinding> = queueFindings([
      { queue: "Telemetry", oldestWaitingMs: 12 * MINUTE },
      { queue: "WorkerCritical", oldestWaitingMs: 3 * MINUTE },
      { queue: "Workflow", oldestWaitingMs: 40 * MINUTE },
      { queue: "Worker", oldestWaitingMs: 5 * MINUTE },
      { queue: "AuditLogWrite", oldestWaitingMs: null },
    ]);

    expect(
      findings.map((finding: InstallationHealthFinding) => {
        return finding.values["queue"];
      }),
    ).toEqual(["Workflow", "WorkerCritical", "Telemetry"]);
    expect(
      new Set(
        findings.map((finding: InstallationHealthFinding) => {
          return finding.id;
        }),
      ).size,
    ).toBe(3);
  });

  test("a queue whose wait could not be read is judged by its count, as before", () => {
    const findings: Array<InstallationHealthFinding> = queueFindings(
      [
        { queue: "Telemetry", oldestWaitingMs: null },
        { queue: "Worker", oldestWaitingMs: 30 * 1000 },
      ],
      {
        queues: [
          { name: "Telemetry", waiting: 5000 },
          { name: "Worker", waiting: 5000 },
        ],
      },
    );

    expect(
      findings.map((finding: InstallationHealthFinding) => {
        return finding.sentence;
      }),
    ).toEqual([
      "5000 jobs are waiting in the Telemetry queue, so the workers are behind.",
    ]);
  });

  test("a reader that does not ask how long keeps the one finding it had", () => {
    expect(
      InstallationHealthUtil.queueFindings(
        facts({
          queues: [
            { name: "Telemetry", waiting: 5000 },
            { name: "Worker", waiting: 3000 },
          ],
        }),
      ).map((finding: InstallationHealthFinding) => {
        return finding.id;
      }),
    ).toEqual([InstallationHealthFindingId.QueueBacklog]);
  });
});

describe("each queue has its own limit, the same in Capacity and in the finding", () => {
  test("paging and the probes' results at two minutes, subscriber fan-outs at five, the rest at ten", () => {
    expect(getQueueWaitLimit("WorkerCritical").nearLimitMs).toBe(2 * MINUTE);
    expect(getQueueWaitLimit("MonitorIngest").nearLimitMs).toBe(2 * MINUTE);
    expect(getQueueWaitLimit("WorkerNotifications").nearLimitMs).toBe(
      5 * MINUTE,
    );
    expect(getQueueWaitLimit("Worker")).toEqual(QUEUE_WAIT_DEFAULT_LIMIT);
    expect(getQueueWaitLimit("Telemetry")).toEqual(QUEUE_WAIT_DEFAULT_LIMIT);
    expect(getQueueWaitLimit("toString")).toEqual(QUEUE_WAIT_DEFAULT_LIMIT);
    expect(QUEUE_WAIT_DEFAULT_LIMIT.nearLimitMs).toBe(10 * MINUTE);
  });

  test("a WorkerCritical job two minutes old is near the limit; a Telemetry job five minutes old is not", () => {
    expect(
      capacityOf([
        { queue: "Telemetry", oldestWaitingMs: 0 },
        { queue: "WorkerCritical", oldestWaitingMs: 2 * MINUTE },
      ]).state,
    ).toBe(InstanceCapacityState.NearLimit);
    expect(
      capacityOf([
        { queue: "Telemetry", oldestWaitingMs: 5 * MINUTE },
        { queue: "WorkerCritical", oldestWaitingMs: 0 },
      ]).state,
    ).toBe(InstanceCapacityState.Healthy);
  });

  test("once near, healthy again only below its own lower line", () => {
    expect(
      capacityOf(
        [{ queue: "WorkerCritical", oldestWaitingMs: 40 * 1000 }],
        true,
      ).state,
    ).toBe(InstanceCapacityState.NearLimit);
    expect(
      capacityOf(
        [{ queue: "WorkerCritical", oldestWaitingMs: 20 * 1000 }],
        true,
      ).state,
    ).toBe(InstanceCapacityState.Healthy);
  });

  test("Capacity names the queue furthest past its own limit", () => {
    expect(
      capacityOf([
        { queue: "Telemetry", oldestWaitingMs: 12 * MINUTE },
        { queue: "MonitorIngest", oldestWaitingMs: 5 * MINUTE },
      ]).queue,
    ).toEqual({ queue: "MonitorIngest", oldestWaitingMs: 5 * MINUTE });
  });

  test.each(
    INSTANCE_CAPACITY_QUEUES.flatMap((queue: string) => {
      return [0, 1, 2, 3, 5, 6, 9, 10, 11, 30, 61].map(
        (minutes: number): [string, number] => {
          return [queue, minutes];
        },
      );
    }),
  )(
    "%s, its oldest job %i minutes old: Capacity and the finding agree",
    (queue: string, minutes: number) => {
      const waits: Array<QueueWaitReading> = [
        { queue: queue, oldestWaitingMs: minutes * MINUTE },
      ];

      expect(capacityOf(waits).state === InstanceCapacityState.NearLimit).toBe(
        queueFindings(waits).length === 1,
      );
    },
  );
});

describe("the fix names this install's setting, the same as Capacity's", () => {
  const behind: Array<QueueWaitReading> = [
    { queue: "Worker", oldestWaitingMs: 20 * MINUTE },
  ];

  function fixOf(
    installKind: ServerInstallKind | undefined,
    runBy: QueueJobsRunBy | undefined,
    overrides: Partial<InstallationHealthFacts> = {},
    waits: Array<QueueWaitReading> = behind,
  ): InstallationHealthFinding {
    return queueFindings(waits, {
      installKind: installKind,
      queueJobsRunBy: runBy,
      ...overrides,
    })[0]!;
  }

  test("Docker Compose, the app running the jobs: the worker profile, never a Helm value", () => {
    const finding: InstallationHealthFinding = fixOf(
      ServerInstallKind.DockerCompose,
      QueueJobsRunBy.App,
    );

    expect(finding.fix).toBe(
      QUEUE_JOBS_SETTINGS[ServerInstallKind.DockerCompose][QueueJobsRunBy.App]
        .template,
    );
    expect(finding.fixSentence).toBe(
      "The app runs the background jobs: give it more memory and CPU, or start the worker profile of docker-compose.scale.yml to run them on workers of their own (COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml and COMPOSE_PROFILES=worker in config.env, with DISABLE_QUEUE_WORKERS=true).",
    );
    expect(finding.fixSentence).not.toMatch(HELM_ONLY);
  });

  test("Docker Compose, the worker profile running them: WORKER_REPLICAS", () => {
    const finding: InstallationHealthFinding = fixOf(
      ServerInstallKind.DockerCompose,
      QueueJobsRunBy.Workers,
    );

    expect(finding.fixSentence).toBe(
      "Let more workers run: raise WORKER_REPLICAS in config.env, or let each run more jobs at once with WORKER_CONCURRENCY, and give them the memory and CPU to match.",
    );
    expect(finding.fixSentence).not.toMatch(HELM_ONLY);
  });

  test("the Helm chart with worker.enabled false: app.replicaCount or worker.enabled, never worker.replicaCount", () => {
    const finding: InstallationHealthFinding = fixOf(
      ServerInstallKind.Kubernetes,
      QueueJobsRunBy.App,
    );

    expect(finding.fixSentence).toBe(
      "The app pods run the background jobs while worker.enabled is false: raise app.replicaCount (app.keda.maxReplicas with KEDA), or turn the worker tier on.",
    );
    expect(finding.fixSentence).not.toContain("worker.replicaCount");
    expect(finding.fixSentence).not.toMatch(COMPOSE_ONLY);
  });

  test("the Helm chart's worker tier: worker.keda.maxReplicas with KEDA, or worker.replicaCount", () => {
    expect(
      fixOf(ServerInstallKind.Kubernetes, QueueJobsRunBy.Workers).fixSentence,
    ).toBe(
      "Let more workers run: raise worker.keda.maxReplicas with KEDA, or worker.replicaCount.",
    );
  });

  test("each sentence names only its install's settings", () => {
    const compose: Array<QueueJobsSetting> = Object.values(
      QUEUE_JOBS_SETTINGS[ServerInstallKind.DockerCompose],
    );
    const kubernetes: Array<QueueJobsSetting> = Object.values(
      QUEUE_JOBS_SETTINGS[ServerInstallKind.Kubernetes],
    );

    for (const setting of compose) {
      expect(setting.template).not.toMatch(HELM_ONLY);

      for (const name of Object.values(setting.slots)) {
        expect(name).toMatch(ENVIRONMENT_SETTING);
      }
    }

    for (const setting of kubernetes) {
      expect(setting.template).not.toMatch(COMPOSE_ONLY);

      for (const name of Object.values(setting.slots)) {
        expect(name).not.toMatch(ENVIRONMENT_SETTING);
      }
    }

    for (const setting of [...compose, ...kubernetes]) {
      expect(getTemplatePlaceholders(setting.template).sort()).toEqual(
        Object.keys(setting.slots).sort(),
      );
    }
  });

  test("Capacity's setting is the same sentence, on each install and for each tier", () => {
    for (const installKind of [
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Kubernetes,
    ]) {
      for (const runBy of [QueueJobsRunBy.App, QueueJobsRunBy.Workers]) {
        const result: InstanceCapacityResult = InstanceCapacityUtil.evaluate({
          facts: {
            valkey: [],
            queues: behind,
            postgres: null,
            probes: null,
            hasGlobalProbes: null,
            isTelemetryWriterShedding: false,
            valkeyRefusePercent: 0,
            installKind: installKind,
            queueJobsRunBy: runBy,
          },
        })[1]!;

        expect(result.queueJobsRunBy).toBe(runBy);
        expect(
          InstanceCapacityUtil.getSettingSentence(
            result.setting,
            result.installKind,
            result.queueJobsRunBy,
          ).template,
        ).toBe(fixOf(installKind, runBy).fix);
        // As the Capacity page reads it back from the API.
        expect(
          InstanceCapacityUtil.parseResult(JSON.parse(JSON.stringify(result)))
            ?.queueJobsRunBy,
        ).toBe(runBy);
      }
    }
  });

  describe("a critical queue the install leaves to critical workers (#12914)", () => {
    const queueWorkersOn: (
      installKind: ServerInstallKind,
    ) => InstallationHealthQueueWorkers = (
      installKind: ServerInstallKind,
    ): InstallationHealthQueueWorkers => {
      return {
        installKind: installKind,
        queuesWorkedHere: [],
        criticalWorkerQueues: [...CRITICAL_WORKER_QUEUES],
      };
    };
    const criticalFixOf: (
      installKind: ServerInstallKind,
      queue: string,
    ) => InstallationHealthFinding = (
      installKind: ServerInstallKind,
      queue: string,
    ): InstallationHealthFinding => {
      return fixOf(
        installKind,
        QueueJobsRunBy.Workers,
        { queueWorkers: queueWorkersOn(installKind) },
        [{ queue: queue, oldestWaitingMs: 20 * MINUTE }],
      );
    };

    test("on Docker Compose: CRITICAL_WORKER_REPLICAS, never WORKER_REPLICAS", () => {
      const finding: InstallationHealthFinding = criticalFixOf(
        ServerInstallKind.DockerCompose,
        "WorkerCritical",
      );

      expect(finding.fix).toBe(
        QUEUE_JOBS_SETTINGS[ServerInstallKind.DockerCompose][
          QueueJobsRunBy.CriticalWorkers
        ].template,
      );
      expect(finding.fixSentence).toBe(
        "Let more critical workers run: raise CRITICAL_WORKER_REPLICAS in config.env, and give them the memory and CPU to match.",
      );
      expect(finding.fixSentence).not.toMatch(HELM_ONLY);
    });

    test("on the Helm chart: criticalWorker.keda.maxReplicas with KEDA, or criticalWorker.replicaCount", () => {
      expect(
        criticalFixOf(ServerInstallKind.Kubernetes, "MonitorIngest")
          .fixSentence,
      ).toBe(
        "Let more critical workers run: raise criticalWorker.keda.maxReplicas with KEDA, or criticalWorker.replicaCount.",
      );
    });

    test("the queues the critical workers do not take keep the workers' setting", () => {
      for (const queue of ["Worker", "WorkerNotifications", "Telemetry"]) {
        expect(criticalFixOf(ServerInstallKind.Kubernetes, queue).fix).toBe(
          QUEUE_JOBS_SETTINGS[ServerInstallKind.Kubernetes][
            QueueJobsRunBy.Workers
          ].template,
        );
      }
    });

    test("an install OneUptime cannot tell names the critical workers on both", () => {
      expect(
        criticalFixOf(ServerInstallKind.Unknown, "WorkerCritical").fix,
      ).toBe(QUEUE_WORKERS_BACKLOG_FIX.criticalWorkers);
    });

    test("Capacity's setting is the same sentence, and the page reads it back", () => {
      for (const installKind of [
        ServerInstallKind.DockerCompose,
        ServerInstallKind.Kubernetes,
      ]) {
        const result: InstanceCapacityResult = InstanceCapacityUtil.evaluate({
          facts: {
            valkey: [],
            queues: [{ queue: "WorkerCritical", oldestWaitingMs: 20 * MINUTE }],
            postgres: null,
            probes: null,
            hasGlobalProbes: null,
            isTelemetryWriterShedding: false,
            valkeyRefusePercent: 0,
            installKind: installKind,
            queueJobsRunBy: QueueJobsRunBy.Workers,
            criticalWorkerQueues: [...CRITICAL_WORKER_QUEUES],
          },
        })[1]!;

        expect(result.queueJobsRunBy).toBe(QueueJobsRunBy.CriticalWorkers);
        expect(
          InstanceCapacityUtil.getSettingSentence(
            result.setting,
            result.installKind,
            result.queueJobsRunBy,
          ).template,
        ).toBe(criticalFixOf(installKind, "WorkerCritical").fix);
        expect(
          InstanceCapacityUtil.parseResult(JSON.parse(JSON.stringify(result)))
            ?.queueJobsRunBy,
        ).toBe(QueueJobsRunBy.CriticalWorkers);
      }
    });

    test("who runs one queue's jobs", () => {
      const critical: Array<string> = [...CRITICAL_WORKER_QUEUES];

      expect(
        getQueueJobsRunByOf({
          queue: "WorkerCritical",
          runBy: QueueJobsRunBy.Workers,
          criticalWorkerQueues: critical,
        }),
      ).toBe(QueueJobsRunBy.CriticalWorkers);
      expect(
        getQueueJobsRunByOf({
          queue: "Worker",
          runBy: QueueJobsRunBy.Workers,
          criticalWorkerQueues: critical,
        }),
      ).toBe(QueueJobsRunBy.Workers);
      // No critical workers: whoever runs the background jobs, as before.
      expect(
        getQueueJobsRunByOf({
          queue: "WorkerCritical",
          runBy: QueueJobsRunBy.App,
        }),
      ).toBe(QueueJobsRunBy.App);
      expect(
        getQueueJobsRunByOf({
          queue: undefined,
          runBy: QueueJobsRunBy.App,
          criticalWorkerQueues: critical,
        }),
      ).toBe(QueueJobsRunBy.App);
      expect(readQueueJobsRunByValue("critical-workers")).toBe(
        QueueJobsRunBy.CriticalWorkers,
      );
      expect(readQueueJobsRunByValue("critical")).toBeUndefined();
    });
  });

  test("an install OneUptime cannot tell keeps the fix that names neither", () => {
    expect(fixOf(undefined, QueueJobsRunBy.App).fix).toBe(
      "Give the workers more memory and CPU, and read the app's log for jobs that keep failing.",
    );
    expect(fixOf(ServerInstallKind.Unknown, QueueJobsRunBy.Workers).fix).toBe(
      "Give the workers more memory and CPU, and read the app's log for jobs that keep failing.",
    );
    expect(fixOf(ServerInstallKind.Kubernetes, undefined).fix).toBe(
      "Give the workers more memory and CPU, and read the app's log for jobs that keep failing.",
    );
  });

  test("PostgreSQL near its connection limit: that first, since more workers would ask for more", () => {
    const finding: InstallationHealthFinding = fixOf(
      ServerInstallKind.Kubernetes,
      QueueJobsRunBy.Workers,
      { postgresHealth: { activeConnections: 95, maxConnections: 100 } },
    );

    expect(finding.fix).toBe(
      INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.postgresFirst,
    );
  });

  test("ClickHouse refusing inserts: that first for the Telemetry queue, the setting for the rest", () => {
    const refusing: Partial<InstallationHealthFacts> = {
      clickhouseHealth: { isInsertBackpressureActive: true },
    };
    const findings: Array<InstallationHealthFinding> = queueFindings(
      [
        { queue: "Telemetry", oldestWaitingMs: 30 * MINUTE },
        { queue: "Worker", oldestWaitingMs: 20 * MINUTE },
      ],
      {
        installKind: ServerInstallKind.Kubernetes,
        queueJobsRunBy: QueueJobsRunBy.Workers,
        ...refusing,
      },
    );

    expect(
      findings.map((finding: InstallationHealthFinding) => {
        return [finding.values["queue"], finding.fix];
      }),
    ).toEqual([
      ["Telemetry", INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.clickhouseFirst],
      [
        "Worker",
        QUEUE_JOBS_SETTINGS[ServerInstallKind.Kubernetes][
          QueueJobsRunBy.Workers
        ].template,
      ],
    ]);
  });
});

describe("who runs the background jobs", () => {
  test.each([
    [{}, QueueJobsRunBy.App],
    [{ APP_ROLE: "all" }, QueueJobsRunBy.App],
    [{ DISABLE_QUEUE_WORKERS: "false" }, QueueJobsRunBy.App],
    [{ RECEIVES_INGRESS_TRAFFIC: "true" }, QueueJobsRunBy.App],
    [{ DISABLE_QUEUE_WORKERS: "true" }, QueueJobsRunBy.Workers],
    [{ APP_ROLE: " Worker " }, QueueJobsRunBy.Workers],
    [
      {
        APP_ROLE: "all",
        DISABLE_QUEUE_WORKERS: "false",
        RECEIVES_INGRESS_TRAFFIC: "false",
      },
      QueueJobsRunBy.Workers,
    ],
  ])("%j: %s", (env: Record<string, string>, runBy: QueueJobsRunBy) => {
    expect(readQueueJobsRunBy(env)).toBe(runBy);
  });
});

describe("every Admin Dashboard language", () => {
  const sentences: Array<string> = [
    ...Object.values(INSTALLATION_HEALTH_QUEUE_WAITED_WORDS),
    ...Object.values(INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX),
    ...Object.values(QUEUE_JOBS_SETTINGS).flatMap(
      (settings: Readonly<Record<QueueJobsRunBy, QueueJobsSetting>>) => {
        return Object.values(settings).map((setting: QueueJobsSetting) => {
          return setting.template;
        });
      },
    ),
  ];

  test.each(
    fs
      .readdirSync(ADMIN_LOCALES)
      .filter((file: string): boolean => {
        return file.endsWith(".json");
      })
      .map((file: string): Array<string> => {
        return [file];
      }),
  )("%s has each sentence, with its placeholders", (file: string) => {
    const locale: Record<string, unknown> = JSON.parse(
      fs.readFileSync(path.join(ADMIN_LOCALES, file), "utf8"),
    ) as Record<string, unknown>;

    for (const sentence of sentences) {
      expect({ file, sentence, has: typeof locale[sentence] }).toEqual({
        file,
        sentence,
        has: "string",
      });
      expect(getTemplatePlaceholders(String(locale[sentence])).sort()).toEqual(
        getTemplatePlaceholders(sentence).sort(),
      );
    }

    // A limit under a minute, a plural: its "other" key, and that plus "_one".
    for (const key of [
      QUEUE_WAIT_SECONDS.other,
      `${QUEUE_WAIT_SECONDS.other}_one`,
    ]) {
      expect({ file, key, has: typeof locale[key] }).toEqual({
        file,
        key,
        has: "string",
      });
      expect(getTemplatePlaceholders(String(locale[key]))).toEqual(["count"]);
    }
  });
});
