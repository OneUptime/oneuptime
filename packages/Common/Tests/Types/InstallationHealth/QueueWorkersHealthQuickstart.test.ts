import InstallationHealthUtil, {
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  QUEUE_BACKLOG_LIMIT,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { getInstallKindWords } from "../../../Types/InstallationHealth/InstallKindWords";
import { getQueueBacklogFix } from "../../../Types/InstallationHealth/QueueBacklog";
import QueueWorkersHealthUtil, {
  INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX,
  INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX_ON,
  INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX,
  InstallationHealthQueue,
  InstallationHealthQueueWorkers,
} from "../../../Types/InstallationHealth/QueueWorkersHealth";
import InstanceCapacityUtil, {
  InstanceCapacitySetting,
} from "../../../Types/InstanceCapacity/InstanceCapacity";
import {
  QUEUE_JOBS_ON_QUICKSTART,
  QUEUE_JOBS_SETTINGS,
  QueueJobsRunBy,
  QueueJobsSetting,
  getQueueJobsSetting,
} from "../../../Types/InstanceCapacity/QueueWait";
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
const CRITICAL_QUEUES_PATTERN: RegExp =
  /pub const fn is_critical\(self\) -> bool \{[\s\S]*?matches!\(\s*self,([\s\S]*?)\)/;
const SELF_VARIANT_PATTERN: RegExp = /Self::([A-Z]\w+)/g;
const CRITICAL_QUEUES_MATCH: RegExpMatchArray | null =
  RUST_WORKERS_QUEUES_SOURCE.match(CRITICAL_QUEUES_PATTERN);
const CRITICAL_WORKER_QUEUES: Array<string> = [
  ...(CRITICAL_QUEUES_MATCH?.[1] || "").matchAll(SELF_VARIANT_PATTERN),
].map((match: RegExpMatchArray): string => {
  return match[1] as string;
});

/*
 * WHO WORKS THE QUEUES ON THE STANDALONE QUICKSTART, IN ITS OWN STEPS
 * (#13059).
 *
 * compose.quickstart.yml runs no worker, critical worker or telemetry
 * writer containers: its app works every queue, unless its .env says
 * otherwise. Its fixes of the queues no server works, of a backlog, and
 * Capacity's setting for more room give the server's memory and CPU to the
 * app, or give it back the queues its .env took from it, in the .env
 * beside compose.quickstart.yml - never a worker profile, config.env,
 * npm start or a Helm value. Docker Compose, Kubernetes and a server that
 * cannot tell read what they read before.
 */

const QUICKSTART: ServerInstallKind = ServerInstallKind.DockerComposeQuickstart;

// <repo>/packages/Common/Tests/Types/InstallationHealth -> <repo>
const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../..");

/*
 * What the quickstart does not have: config.env, npm, the full install's
 * Compose files, profiles and diagnose.sh, Helm and kubectl, a bare
 * `docker compose` that would not find compose.quickstart.yml, and Helm
 * values, which are camelCase or dotted paths (worker.enabled).
 */
const NOT_ON_THE_QUICKSTART: RegExp =
  /config\.env|\bnpm\b|docker-compose\.|diagnose\.sh|COMPOSE_PROFILES|COMPOSE_FILE|--profile|\bHelm\b|\bhelm\b|kubectl|values\.yaml|docker compose (?!-f compose\.quickstart\.yml)|\b[a-z]+[A-Z][A-Za-z]*\b|\b[a-z]+\.(?!env\b|yml\b|json\b|tar\b|dump\b|quickstart\b|seccomp\b)[a-z][A-Za-z]*/;

const namesWhatTheQuickstartLacks: (text: string) => string | null = (
  text: string,
): string | null => {
  return NOT_ON_THE_QUICKSTART.exec(text)?.[0] || null;
};

const QUICKSTART_COMPOSE: string = fs.readFileSync(
  path.join(REPOSITORY_ROOT, "compose.quickstart.yml"),
  "utf8",
);

// A setting compose.quickstart.yml hands on from .env: ${NAME...}, or NAME: null.
const isReadFromDotEnv: (name: string) => boolean = (name: string): boolean => {
  return (
    QUICKSTART_COMPOSE.includes(`\${${name}:`) ||
    QUICKSTART_COMPOSE.includes(`\${${name}}`) ||
    new RegExp(`^\\s+${name}: null$`, "m").test(QUICKSTART_COMPOSE)
  );
};

// The settings a sentence names: UPPER_SNAKE_CASE words, with an underscore.
const settingsNamedIn: (text: string) => Array<string> = (
  text: string,
): Array<string> => {
  return Array.from(
    new Set(text.match(/\b[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)+\b/g) || []),
  );
};

// Every sentence the queues' fixes word for the quickstart.
const QUICKSTART_SENTENCES: Array<string> = Array.from(
  new Set<string>([
    INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.quickstart,
    INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.criticalWorkersOnQuickstart,
    INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.worksHereOnQuickstart,
    INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.workerTierOnQuickstart,
    INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.criticalWorkersOnQuickstart,
    INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.telemetryWritersOnQuickstart,
    ...Object.values(QUEUE_JOBS_ON_QUICKSTART),
  ]),
);

// Every queue worked, nothing late.
const ALL_WORKED: Array<InstallationHealthQueue> = [
  "Worker",
  "WorkerCritical",
  "WorkerNotifications",
  "Telemetry",
  "MonitorIngest",
  "RecordCreatedFollowUp",
].map((name: string): InstallationHealthQueue => {
  return { name, waiting: 0, workers: 1, overdue: 0 };
});

const queuesWith: (
  changed: Record<string, Partial<InstallationHealthQueue>>,
) => Array<InstallationHealthQueue> = (
  changed: Record<string, Partial<InstallationHealthQueue>>,
): Array<InstallationHealthQueue> => {
  return ALL_WORKED.map(
    (queue: InstallationHealthQueue): InstallationHealthQueue => {
      return { ...queue, ...(changed[queue.name] || {}) };
    },
  );
};

const facts: (
  overrides?: Partial<InstallationHealthFacts>,
) => InstallationHealthFacts = (
  overrides: Partial<InstallationHealthFacts> = {},
): InstallationHealthFacts => {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: ALL_WORKED,
    version: {
      current: "18.4.0",
      latest: "18.4.0",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    installKind: QUICKSTART,
    ...overrides,
  };
};

// Who works the queues, as the answering server says it.
const workersOn: (
  installKind: ServerInstallKind,
  overrides?: Partial<InstallationHealthQueueWorkers>,
) => InstallationHealthQueueWorkers = (
  installKind: ServerInstallKind,
  overrides: Partial<InstallationHealthQueueWorkers> = {},
): InstallationHealthQueueWorkers => {
  return {
    installKind: installKind,
    queuesWorkedHere: [],
    workerDeployment: null,
    hasTelemetryWriters: false,
    ...overrides,
  };
};

const findingOf: (
  findingFacts: InstallationHealthFacts,
  id: InstallationHealthFindingId,
) => InstallationHealthFinding = (
  findingFacts: InstallationHealthFacts,
  id: InstallationHealthFindingId,
): InstallationHealthFinding => {
  const finding: InstallationHealthFinding | undefined =
    InstallationHealthUtil.evaluate(findingFacts).find(
      (candidate: InstallationHealthFinding): boolean => {
        return candidate.id === id;
      },
    );

  expect(finding).toBeDefined();

  return finding!;
};

describe("every sentence the queues' fixes word for the quickstart", () => {
  test("there are some", () => {
    expect(QUICKSTART_SENTENCES.length).toBeGreaterThanOrEqual(4);
  });

  test("none names what the quickstart does not have, and each names its own steps", () => {
    for (const sentence of QUICKSTART_SENTENCES) {
      expect({
        sentence,
        names: namesWhatTheQuickstartLacks(sentence),
        isQuickstarts: sentence.includes("compose.quickstart.yml"),
      }).toEqual({ sentence, names: null, isQuickstarts: true });
    }
  });

  test("each is a sentence with nothing to fill in, as the fixes it stands beside", () => {
    for (const sentence of QUICKSTART_SENTENCES) {
      expect({ sentence, isSentence: sentence.endsWith(".") }).toEqual({
        sentence,
        isSentence: true,
      });
      expect(getTemplatePlaceholders(sentence)).toEqual(
        getTemplatePlaceholders(
          INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.unknown,
        ),
      );
    }
  });

  test("each setting they name is one compose.quickstart.yml hands on from .env", () => {
    for (const sentence of QUICKSTART_SENTENCES) {
      for (const setting of settingsNamedIn(sentence)) {
        expect({ setting, read: isReadFromDotEnv(setting) }).toEqual({
          setting,
          read: true,
        });
      }
    }

    // The ones that give the queues back to the app.
    expect(settingsNamedIn(QUICKSTART_SENTENCES.join(" ")).sort()).toEqual([
      "DISABLE_QUEUE_WORKERS",
      "TELEMETRY_WRITER_URL",
      "WORKER_QUEUES",
    ]);
  });

  test("each is in the lists the locales read", () => {
    const listed: Array<string> = [
      ...Object.values(INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX),
      ...Object.values(INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX),
      ...Object.values(QUEUE_JOBS_SETTINGS).flatMap(
        (
          settings: Readonly<Record<QueueJobsRunBy, QueueJobsSetting>>,
        ): Array<string> => {
          return Object.values(settings).map(
            (setting: QueueJobsSetting): string => {
              return setting.template;
            },
          );
        },
      ),
    ];

    for (const sentence of QUICKSTART_SENTENCES) {
      expect(listed).toContain(sentence);
    }
  });
});

describe("queues no server takes jobs from, on the quickstart", () => {
  test("the app is given every queue back, in .env beside compose.quickstart.yml", () => {
    const fix: { fix: string; values: Record<string, string> } | null =
      QueueWorkersHealthUtil.getNoWorkersFix(workersOn(QUICKSTART), [
        "WorkerCritical",
        "Worker",
      ]);

    expect(fix).toEqual({
      fix: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.quickstart,
      values: {},
    });
    expect(fix!.fix).toContain("DISABLE_QUEUE_WORKERS=false");
    expect(fix!.fix).toContain("WORKER_QUEUES");
    expect(fix!.fix).toContain(
      "Then run docker compose -f compose.quickstart.yml up -d.",
    );
  });

  test("the queues WORKER_QUEUES leaves to critical workers: it runs none, so WORKER_QUEUES comes out of .env", () => {
    const fix: { fix: string; values: Record<string, string> } | null =
      QueueWorkersHealthUtil.getNoWorkersFix(
        workersOn(QUICKSTART, {
          queuesWorkedHere: ["Worker", "WorkerNotifications", "Telemetry"],
          criticalWorkerQueues: [...CRITICAL_WORKER_QUEUES],
        }),
        ["WorkerCritical", "MonitorIngest"],
      );

    expect(fix).toEqual({
      fix: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.criticalWorkersOnQuickstart,
      values: {},
    });
    expect(fix!.fix).toContain("Remove WORKER_QUEUES from .env");
  });

  test("its app working them, yet not connected: the words every install reads, which hold there", () => {
    const fix: { fix: string; values: Record<string, string> } | null =
      QueueWorkersHealthUtil.getNoWorkersFix(
        workersOn(QUICKSTART, { queuesWorkedHere: ["WorkerCritical"] }),
        ["WorkerCritical"],
      );

    expect(fix?.fix).toBe(INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.worksHere);
    expect(
      namesWhatTheQuickstartLacks(
        INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.worksHere,
      ),
    ).toBeNull();
  });

  test("a server that did not say who works its queues: the quickstart's own fix there, the catalogue's elsewhere", () => {
    expect(
      QueueWorkersHealthUtil.getNoWorkersFix(null, ["Worker"], QUICKSTART),
    ).toEqual({
      fix: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.quickstart,
      values: {},
    });

    for (const installKind of [
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Kubernetes,
      ServerInstallKind.Unknown,
      null,
      undefined,
    ]) {
      expect(
        QueueWorkersHealthUtil.getNoWorkersFix(
          undefined,
          ["Worker"],
          installKind,
        ),
      ).toBeNull();
    }

    expect(QueueWorkersHealthUtil.getNoWorkersFix(null, ["Worker"])).toBeNull();
  });

  test("the catalogue's fix, worded by install with fixOn: the quickstart's own, and `unknown` for the rest", () => {
    const catalogueFix: string =
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.NoQueueWorkers].fix;

    expect(catalogueFix).toBe(INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.unknown);
    expect(
      getInstallKindWords({
        installKind: QUICKSTART,
        both: catalogueFix,
        byInstallKind: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX_ON,
      }),
    ).toBe(INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.quickstart);

    for (const installKind of [
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Kubernetes,
      ServerInstallKind.Unknown,
    ]) {
      expect(
        getInstallKindWords({
          installKind: installKind,
          both: catalogueFix,
          byInstallKind: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX_ON,
        }),
      ).toBe(catalogueFix);
    }
  });

  test("Docker Compose, Kubernetes and a server that cannot tell read what they read before", () => {
    expect(
      QueueWorkersHealthUtil.getNoWorkersFix(
        workersOn(ServerInstallKind.DockerCompose),
        ["Worker"],
        ServerInstallKind.DockerCompose,
      ),
    ).toEqual({
      fix: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.dockerCompose,
      values: {},
    });
    expect(
      QueueWorkersHealthUtil.getNoWorkersFix(
        workersOn(ServerInstallKind.Kubernetes, {
          workerDeployment: "oneuptime-worker",
        }),
        ["Worker"],
      ),
    ).toEqual({
      fix: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.kubernetes,
      values: { workerDeployment: "oneuptime-worker" },
    });
    expect(
      QueueWorkersHealthUtil.getNoWorkersFix(
        workersOn(ServerInstallKind.Unknown),
        ["Worker"],
      ),
    ).toEqual({
      fix: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.unknown,
      values: {},
    });

    const critical: (
      installKind: ServerInstallKind,
    ) => { fix: string; values: Record<string, string> } | null = (
      installKind: ServerInstallKind,
    ): { fix: string; values: Record<string, string> } | null => {
      return QueueWorkersHealthUtil.getNoWorkersFix(
        workersOn(installKind, {
          criticalWorkerQueues: [...CRITICAL_WORKER_QUEUES],
        }),
        ["WorkerCritical"],
      );
    };

    expect(critical(ServerInstallKind.DockerCompose)?.fix).toBe(
      INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.criticalWorkersOnDockerCompose,
    );
    expect(critical(ServerInstallKind.Kubernetes)).toEqual({
      fix: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.criticalWorkersOnKubernetes,
      values: { criticalWorkerDeployment: "<release>-critical-worker" },
    });
    expect(critical(ServerInstallKind.Unknown)?.fix).toBe(
      INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.criticalWorkers,
    );
  });

  test("the finding a quickstart raises, filled in, names its own steps", () => {
    const finding: InstallationHealthFinding = findingOf(
      facts({
        queues: queuesWith({ WorkerCritical: { workers: 0 } }),
        queueWorkers: workersOn(QUICKSTART),
      }),
      InstallationHealthFindingId.NoQueueWorkers,
    );

    expect(finding.fix).toBe(
      INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.quickstart,
    );
    expect(namesWhatTheQuickstartLacks(finding.fixSentence || "")).toBeNull();
    expect(finding.fixSentence).toContain("compose.quickstart.yml");
  });
});

describe("a backlog's fix on the quickstart", () => {
  const backlogFixOf: (
    installKind: ServerInstallKind,
    queueName: string,
    overrides?: Partial<InstallationHealthQueueWorkers>,
  ) => string | null = (
    installKind: ServerInstallKind,
    queueName: string,
    overrides: Partial<InstallationHealthQueueWorkers> = {},
  ): string | null => {
    return QueueWorkersHealthUtil.getBacklogFix(
      workersOn(installKind, overrides),
      queueName,
    );
  };

  test("a queue its app works: the server's memory and CPU, and the app's log", () => {
    const fix: string | null = backlogFixOf(QUICKSTART, "Worker", {
      queuesWorkedHere: ["Worker"],
    });

    expect(fix).toBe(
      INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.worksHereOnQuickstart,
    );
    expect(fix).toContain("docker compose -f compose.quickstart.yml logs app");
  });

  test("a queue its .env took from the app: the app is given it back", () => {
    expect(backlogFixOf(QUICKSTART, "Worker")).toBe(
      INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.workerTierOnQuickstart,
    );
    expect(
      backlogFixOf(QUICKSTART, "WorkerCritical", {
        criticalWorkerQueues: [...CRITICAL_WORKER_QUEUES],
      }),
    ).toBe(INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.criticalWorkersOnQuickstart);
  });

  test("telemetry handed to telemetry writers it does not run: TELEMETRY_WRITER_URL comes out of .env", () => {
    const fix: string | null = backlogFixOf(QUICKSTART, "Telemetry", {
      queuesWorkedHere: ["Telemetry"],
      hasTelemetryWriters: true,
    });

    expect(fix).toBe(
      INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.telemetryWritersOnQuickstart,
    );
    expect(fix).toContain("remove TELEMETRY_WRITER_URL from .env");
  });

  test("Docker Compose, Kubernetes and a server that cannot tell read what they read before", () => {
    for (const installKind of [
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Kubernetes,
      ServerInstallKind.Unknown,
    ]) {
      expect(
        backlogFixOf(installKind, "Worker", { queuesWorkedHere: ["Worker"] }),
      ).toBe(INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.worksHere);
      expect(backlogFixOf(installKind, "Worker")).toBe(
        INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.workerTier,
      );
      expect(
        backlogFixOf(installKind, "MonitorIngest", {
          criticalWorkerQueues: [...CRITICAL_WORKER_QUEUES],
        }),
      ).toBe(INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.criticalWorkers);
      expect(
        backlogFixOf(installKind, "Telemetry", { hasTelemetryWriters: true }),
      ).toBe(INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.telemetryWriters);
    }

    expect(QueueWorkersHealthUtil.getBacklogFix(null, "Worker")).toBeNull();
  });

  test("the finding a quickstart raises, filled in, names its own steps", () => {
    const finding: InstallationHealthFinding = findingOf(
      facts({
        queues: queuesWith({ Worker: { waiting: QUEUE_BACKLOG_LIMIT + 1 } }),
        queueWorkers: workersOn(QUICKSTART, { queuesWorkedHere: ["Worker"] }),
      }),
      InstallationHealthFindingId.QueueBacklog,
    );

    expect(finding.fix).toBe(
      INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.worksHereOnQuickstart,
    );
    expect(namesWhatTheQuickstartLacks(finding.fixSentence || "")).toBeNull();
  });
});

describe("a queue whose oldest job waited too long, and Capacity's setting, on the quickstart", () => {
  const waitFixOf: (
    installKind: ServerInstallKind | undefined,
    runBy: QueueJobsRunBy | undefined,
    queue: string,
    overrides?: { hasTelemetryWriters?: boolean },
  ) => { fix: string; values: Record<string, string> } | null = (
    installKind: ServerInstallKind | undefined,
    runBy: QueueJobsRunBy | undefined,
    queue: string,
    overrides: { hasTelemetryWriters?: boolean } = {},
  ): { fix: string; values: Record<string, string> } | null => {
    return getQueueBacklogFix({
      queue: queue,
      installKind: installKind,
      runBy: runBy,
      isPostgresNearConnectionLimit: false,
      isClickhouseRefusingInserts: false,
      hasTelemetryWriters: Boolean(overrides.hasTelemetryWriters),
      criticalWorkerQueues: [...CRITICAL_WORKER_QUEUES],
    });
  };

  test("by who runs the jobs: the app, workers its .env left them to, or critical workers", () => {
    expect(waitFixOf(QUICKSTART, QueueJobsRunBy.App, "Worker")).toEqual({
      fix: QUEUE_JOBS_ON_QUICKSTART[QueueJobsRunBy.App],
      values: {},
    });
    expect(waitFixOf(QUICKSTART, QueueJobsRunBy.Workers, "Worker")).toEqual({
      fix: QUEUE_JOBS_ON_QUICKSTART[QueueJobsRunBy.Workers],
      values: {},
    });
    expect(waitFixOf(QUICKSTART, QueueJobsRunBy.App, "WorkerCritical")).toEqual(
      {
        fix: QUEUE_JOBS_ON_QUICKSTART[QueueJobsRunBy.CriticalWorkers],
        values: {},
      },
    );
    expect(
      waitFixOf(QUICKSTART, QueueJobsRunBy.App, "Telemetry", {
        hasTelemetryWriters: true,
      }),
    ).toEqual({
      fix: INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.telemetryWritersOnQuickstart,
      values: {},
    });
  });

  test("the same sentences as the backlog's fix, so both findings say one thing", () => {
    expect(INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.worksHereOnQuickstart).toBe(
      QUEUE_JOBS_ON_QUICKSTART[QueueJobsRunBy.App],
    );
    expect(INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.workerTierOnQuickstart).toBe(
      QUEUE_JOBS_ON_QUICKSTART[QueueJobsRunBy.Workers],
    );
    expect(
      INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.criticalWorkersOnQuickstart,
    ).toBe(QUEUE_JOBS_ON_QUICKSTART[QueueJobsRunBy.CriticalWorkers]);
  });

  test("Capacity's Workers setting says the same, with nothing to fill in", () => {
    for (const runBy of Object.values(QueueJobsRunBy)) {
      expect(getQueueJobsSetting({ installKind: QUICKSTART, runBy })).toEqual({
        template: QUEUE_JOBS_ON_QUICKSTART[runBy],
        slots: {},
      });
      expect(
        InstanceCapacityUtil.getSettingSentence(
          InstanceCapacitySetting.Workers,
          QUICKSTART,
          runBy,
        ),
      ).toEqual({ template: QUEUE_JOBS_ON_QUICKSTART[runBy], slots: {} });
    }
  });

  test("Docker Compose and Kubernetes read their settings as before, and a server that cannot tell none", () => {
    for (const installKind of [
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Kubernetes,
    ] as const) {
      for (const runBy of Object.values(QueueJobsRunBy)) {
        expect(getQueueJobsSetting({ installKind, runBy })).toBe(
          QUEUE_JOBS_SETTINGS[installKind][runBy],
        );
      }
    }

    expect(
      waitFixOf(ServerInstallKind.DockerCompose, QueueJobsRunBy.App, "Worker")
        ?.fix,
    ).toBe(
      QUEUE_JOBS_SETTINGS[ServerInstallKind.DockerCompose][QueueJobsRunBy.App]
        .template,
    );
    expect(
      waitFixOf(ServerInstallKind.Kubernetes, QueueJobsRunBy.App, "Telemetry", {
        hasTelemetryWriters: true,
      })?.fix,
    ).toBe(INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX.telemetryWriters);
    expect(
      waitFixOf(ServerInstallKind.Unknown, QueueJobsRunBy.App, "Worker"),
    ).toBeNull();
    expect(waitFixOf(undefined, QueueJobsRunBy.App, "Worker")).toBeNull();
    expect(
      getQueueJobsSetting({
        installKind: ServerInstallKind.Unknown,
        runBy: QueueJobsRunBy.App,
      }),
    ).toBeNull();
  });

  test("the finding a quickstart raises, filled in, names its own steps", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.queueFindings(
        facts({
          queueWaits: [{ queue: "Worker", oldestWaitingMs: 20 * 60 * 1000 }],
          queueJobsRunBy: QueueJobsRunBy.App,
          queueWorkers: workersOn(QUICKSTART, { queuesWorkedHere: ["Worker"] }),
        }),
      );

    expect(findings).toHaveLength(1);
    expect(findings[0]!.fix).toBe(QUEUE_JOBS_ON_QUICKSTART[QueueJobsRunBy.App]);
    expect(namesWhatTheQuickstartLacks(findings[0]!.fixSentence || "")).toBe(
      null,
    );
  });
});
