import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "Common/Models/DatabaseModels/InstanceHealthLog";
import User from "Common/Models/DatabaseModels/User";
import InstanceHealthLogService from "Common/Server/Services/InstanceHealthLogService";
import MailService from "Common/Server/Services/MailService";
import UserService from "Common/Server/Services/UserService";
import CreateBy from "Common/Server/Types/Database/CreateBy";
import FindOneBy from "Common/Server/Types/Database/FindOneBy";
import { readInstanceCapacityFacts } from "Common/Server/Utils/InstanceHealth/InstanceCapacity";
import * as InstanceCapacitySamples from "Common/Server/Utils/InstanceHealth/InstanceCapacitySamples";
import logger from "Common/Server/Utils/Logger";
import OneUptimeDate from "Common/Types/Date";
import Email from "Common/Types/Email";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import InstanceCapacityUtil, {
  INSTANCE_CAPACITY_QUEUES,
  InstanceCapacityAnswer,
  InstanceCapacityCheck,
  InstanceCapacityFacts,
  InstanceCapacityResult,
  InstanceCapacityState,
  InstanceCapacityValkey,
} from "Common/Types/InstanceCapacity/InstanceCapacity";
import {
  InstanceCapacityForecast,
  InstanceCapacityForecastBasis,
} from "Common/Types/InstanceCapacity/InstanceCapacityForecast";
import { QueueJobsRunBy } from "Common/Types/InstanceCapacity/QueueWait";
import ObjectID from "Common/Types/ObjectID";
import { PostgresVolumeSource } from "Common/Types/InstallationHealth/PostgresDisk";
import { ServerInstallKind } from "Common/Types/ServerSetup/ServerSetupChecklist";
import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import fs from "fs";
import nodePath from "path";

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(),
  };
});

jest.mock("Common/Server/Utils/InstanceHealth/InstanceCapacity", () => {
  return {
    __esModule: true,
    readInstanceCapacityFacts: jest.fn(),
  };
});

import RunCron from "../../../../FeatureSet/Workers/Utils/Cron";
import {
  evaluateInstanceCapacity,
  INSTANCE_CAPACITY_JOB_NAME,
  isCapacityNotificationOn,
  runEvaluateInstanceCapacityWithLock,
} from "../../../../FeatureSet/Workers/Jobs/InstanceHealth/EvaluateInstanceCapacity";
import {
  getCapacityEmailWords,
  toInstanceHealthCheckResult,
} from "../../../../FeatureSet/Workers/Jobs/InstanceHealth/InstanceCapacityNotification";
import {
  getInstanceCapacityAnswer,
  getNearLimitBefore,
  INSTANCE_CAPACITY_EVENT_TYPES,
  InstanceCapacityLatestLogs,
  isCapacityNotificationOpen,
} from "Common/Server/Utils/InstanceHealth/InstanceCapacityReader";
import {
  InstanceHealthCheckResult,
  InstanceHealthEmailWords,
} from "../../../../FeatureSet/Workers/Jobs/InstanceHealth/InstanceHealthNotification";
import { getServerTranslator } from "Common/Server/Utils/ServerTranslation";
import { Translator, createTranslator } from "Common/Types/Translator";
import * as InstanceHealthLock from "../../../../FeatureSet/Workers/Jobs/InstanceHealth/InstanceHealthLock";
import OwnCheckRuns, {
  OwnCheck,
} from "Common/Server/Utils/InstanceHealth/OwnCheckRuns";
import { ENTERPRISE_OWNED_JOB_NAMES } from "../../../../Utils/EnterpriseLoader";

/*
 * TELLING THE MASTER ADMINS BEFORE THIS SERVER RUNS OUT OF ROOM
 * (Workers' InstanceHealth:EvaluateInstanceCapacity).
 *
 * Every five minutes, on every edition, each capacity check moves its own
 * InstanceHealthLog stream through the shared state machine: one email when
 * it gets near its limit - what is running out, how close it is, and the
 * setting that gives it more room - nothing more while it stays there,
 * and a Resolved row once it is healthy again below its lower line. A
 * check that could not read its datastore holds where it is.
 */

const now: Date = new Date("2026-12-03T12:00:00.000Z");
const later: Date = new Date("2026-12-03T13:00:00.000Z");
const MINUTE: number = 60 * 1000;
const GB: number = 1000 * 1000 * 1000;

const readFactsMock: jest.MockedFunction<typeof readInstanceCapacityFacts> =
  readInstanceCapacityFacts as jest.MockedFunction<
    typeof readInstanceCapacityFacts
  >;

const healthyFacts: (
  overrides?: Partial<InstanceCapacityFacts>,
) => InstanceCapacityFacts = (
  overrides: Partial<InstanceCapacityFacts> = {},
): InstanceCapacityFacts => {
  return {
    valkey: [
      {
        instance: InstanceCapacityValkey.Valkey,
        usedBytes: GB,
        maxBytes: 4 * GB,
      },
    ],
    queues: INSTANCE_CAPACITY_QUEUES.map((queue: string) => {
      return { queue, oldestWaitingMs: 0 };
    }),
    postgres: { inUse: 20, max: 100 },
    // The chart's own PostgreSQL, its volume 30% full (#12766).
    postgresDisk: {
      totalBytes: 100 * GB,
      usedBytes: 30 * GB,
      source: PostgresVolumeSource.Chart,
    },
    clickhouseDisks: [
      {
        host: "clickhouse",
        diskName: "default",
        usedBytes: 40 * GB,
        totalBytes: 100 * GB,
      },
    ],
    clickhouseDiskSettings: { isNotificationOn: true, nearLimitPercent: 80 },
    probes: [
      { probeId: "probe-eu", probeName: "Probe EU", monitors: 100, late: 0 },
    ],
    hasGlobalProbes: true,
    isTelemetryWriterShedding: false,
    valkeyRefusePercent: 85,
    ...overrides,
  };
};

// ClickHouse's disk at a share of 100 GB, its notification on or off.
const clickhouseDiskAt: (
  percent: number,
  isNotificationOn?: boolean,
) => InstanceCapacityFacts = (
  percent: number,
  isNotificationOn: boolean = true,
): InstanceCapacityFacts => {
  return healthyFacts({
    clickhouseDisks: [
      {
        host: "chi-oneuptime-0-0",
        diskName: "default",
        usedBytes: percent * GB,
        totalBytes: 100 * GB,
      },
    ],
    clickhouseDiskSettings: { isNotificationOn, nearLimitPercent: 80 },
  });
};

// ClickHouse's disk at a share of 100 GB, forecast to fill in `days` (#12799).
const clickhouseDiskFillingIn: (
  days: number,
  percent?: number,
) => InstanceCapacityFacts = (
  days: number,
  percent: number = 40,
): InstanceCapacityFacts => {
  const forecast: InstanceCapacityForecast = {
    state: "days",
    days,
    perDay: ((100 - percent) * GB) / days,
    basis: InstanceCapacityForecastBasis.Partitions,
    fullAt: new Date(now.getTime() + days * 24 * 60 * MINUTE).toISOString(),
  };

  return healthyFacts({
    clickhouseDisks: [
      {
        host: "chi-oneuptime-0-0",
        diskName: "default",
        usedBytes: percent * GB,
        totalBytes: 100 * GB,
        forecast,
      },
    ],
  });
};

const valkeyUsing: (used: number, max: number) => InstanceCapacityFacts = (
  used: number,
  max: number,
): InstanceCapacityFacts => {
  return healthyFacts({
    valkey: [
      {
        instance: InstanceCapacityValkey.Valkey,
        usedBytes: used,
        maxBytes: max,
      },
    ],
  });
};

function makeLog(
  eventType: InstanceHealthLogEventType,
  status: InstanceHealthLogStatus,
): InstanceHealthLog {
  const log: InstanceHealthLog = new InstanceHealthLog();
  log.id = new ObjectID(`log-${eventType}`);
  log.eventType = eventType;
  log.status = status;
  return log;
}

function makeAdmin(id: string, email: string, language?: string): User {
  const admin: User = new User();
  admin.id = new ObjectID(id);
  admin.email = new Email(email);

  if (language) {
    admin.language = language;
  }

  return admin;
}

// The latest log row of each stream: open where `open` names it.
const useLatestLogs: (
  open?: Partial<Record<InstanceHealthLogEventType, InstanceHealthLogStatus>>,
) => jest.SpyInstance = (
  open: Partial<
    Record<InstanceHealthLogEventType, InstanceHealthLogStatus>
  > = {},
): jest.SpyInstance => {
  return jest
    .spyOn(InstanceHealthLogService, "findOneBy")
    .mockImplementation((async (
      findBy: FindOneBy<InstanceHealthLog>,
    ): Promise<InstanceHealthLog | null> => {
      const eventType: InstanceHealthLogEventType = (
        findBy.query as { eventType: InstanceHealthLogEventType }
      ).eventType;
      const status: InstanceHealthLogStatus | undefined = open[eventType];

      return status ? makeLog(eventType, status) : null;
    }) as never);
};

// The latest log row of each stream, as given: with what a row recorded.
const useLatestLogRows: (
  rows: Partial<Record<InstanceHealthLogEventType, InstanceHealthLog>>,
) => jest.SpyInstance = (
  rows: Partial<Record<InstanceHealthLogEventType, InstanceHealthLog>>,
): jest.SpyInstance => {
  return jest
    .spyOn(InstanceHealthLogService, "findOneBy")
    .mockImplementation((async (
      findBy: FindOneBy<InstanceHealthLog>,
    ): Promise<InstanceHealthLog | null> => {
      return (
        rows[
          (findBy.query as { eventType: InstanceHealthLogEventType }).eventType
        ] || null
      );
    }) as never);
};

// A notification told, and what its row recorded of it.
const toldLog: (
  eventType: InstanceHealthLogEventType,
  metadata?: Record<string, unknown>,
) => InstanceHealthLog = (
  eventType: InstanceHealthLogEventType,
  metadata?: Record<string, unknown>,
): InstanceHealthLog => {
  const log: InstanceHealthLog = makeLog(
    eventType,
    InstanceHealthLogStatus.NotificationActive,
  );

  if (metadata) {
    log.metadata = metadata as never;
  }

  return log;
};

const statusesCreated: (spy: jest.SpyInstance) => Array<[string, string]> = (
  spy: jest.SpyInstance,
): Array<[string, string]> => {
  return spy.mock.calls.map((call: Array<unknown>): [string, string] => {
    const log: InstanceHealthLog = (call[0] as CreateBy<InstanceHealthLog>)
      .data;

    return [String(log.eventType), String(log.status)];
  });
};

describe("a capacity check as the state machine takes it", () => {
  const evaluateWith: (
    facts: InstanceCapacityFacts,
    check: InstanceCapacityCheck,
    wasNearLimit?: boolean,
  ) => InstanceHealthCheckResult | null = (
    facts: InstanceCapacityFacts,
    check: InstanceCapacityCheck,
    wasNearLimit: boolean = false,
  ): InstanceHealthCheckResult | null => {
    const result: InstanceCapacityResult | undefined =
      InstanceCapacityUtil.evaluate({
        facts,
        nearLimitBefore: { [check]: wasNearLimit },
      }).find((candidate: InstanceCapacityResult) => {
        return candidate.check === check;
      });

    return toInstanceHealthCheckResult(result!);
  };

  test("Valkey near its limit: what is running out, how close it is, and the setting to change", () => {
    const check: InstanceHealthCheckResult | null = evaluateWith(
      valkeyUsing(2.9 * GB, 4 * GB),
      InstanceCapacityCheck.ValkeyMemory,
    );

    expect(check).not.toBeNull();
    expect(check!.isBreaching).toBe(true);
    expect(check!.isCritical).toBe(false);
    expect(check!.badgeText).toBe("Capacity Warning");
    expect(check!.subject).toContain(
      "ACTION REQUIRED: Valkey is near its memory limit (72.5% used)",
    );
    expect(check!.details).toEqual([
      { title: "What is running out:", text: "Valkey memory" },
      {
        title: "How close it is:",
        text: "Valkey uses 72.5% of its 4\u00A0GB memory limit.",
      },
      {
        title: "Its limit:",
        // And where OneUptime Health calls it something to fix (#12768).
        text: "Near the limit from 70%, healthy again below 60%. Bulk telemetry is refused from 85%. Critical from 85%: master admins are emailed again, and sent an outage notification by push and SMS.",
      },
      {
        title: "The setting to change:",
        text: "Give Valkey more memory: raise valkey.master.resources.limits.memory, of which Valkey uses 75% (60% with persistence), or set valkey.maxmemory. On Docker Compose, raise VALKEY_MAX_MEMORY. On an external Valkey, raise its maxmemory.",
      },
    ]);
    expect(check!.remediation).toBe(check!.details[3]!.text);
    expect(check!.observedPercent).toBe(72.5);
    expect(check!.thresholdPercent).toBe(70);
    // A size is held to its unit wherever it is written (the doctor's formatBytes).
    expect(check!.breachMessage).toBe(
      "Valkey memory: near the limit. Valkey uses 72.5% of its 4\u00A0GB memory limit.",
    );
    expect(check!.metadata?.["capacityCheck"]).toMatchObject({
      check: InstanceCapacityCheck.ValkeyMemory,
      state: InstanceCapacityState.NearLimit,
    });
  });

  test("Valkey already refusing telemetry is critical", () => {
    const check: InstanceHealthCheckResult | null = evaluateWith(
      valkeyUsing(3.6 * GB, 4 * GB),
      InstanceCapacityCheck.ValkeyMemory,
    );

    expect(check!.isCritical).toBe(true);
    expect(check!.badgeText).toBe("Capacity Critical");
  });

  test("a Valkey with no limit is its own finding", () => {
    const check: InstanceHealthCheckResult | null = evaluateWith(
      valkeyUsing(2.5 * GB, 0),
      InstanceCapacityCheck.ValkeyMemory,
    );

    expect(check!.isBreaching).toBe(true);
    expect(check!.subject).toContain(
      "ACTION REQUIRED: Valkey has no memory limit",
    );
    expect(check!.details[1]!.text).toBe(
      "Valkey has no memory limit: it uses 2.5\u00A0GB, and can grow until the server it runs on runs out of memory.",
    );
    expect(check!.observedPercent).toBeUndefined();
  });

  test("background jobs behind: the queue, its wait held to its word, and the workers' setting", () => {
    const check: InstanceHealthCheckResult | null = evaluateWith(
      healthyFacts({
        queues: [{ queue: "Telemetry", oldestWaitingMs: 14 * MINUTE }],
      }),
      InstanceCapacityCheck.QueueBacklog,
    );

    expect(check!.isBreaching).toBe(true);
    expect(check!.subject).toContain(
      "ACTION REQUIRED: Background jobs are falling behind (the Telemetry queue's oldest job has waited 14\u00A0minutes)",
    );
    // An email's English holds a figure to its duration's word; a record's does not.
    expect(check!.details[1]!.text).toBe(
      "The oldest job in the Telemetry queue has waited 14\u00A0minutes.",
    );
    expect(check!.breachMessage).toBe(
      "Background jobs: near the limit. The oldest job in the Telemetry queue has waited 14 minutes.",
    );
    expect(check!.remediation).toBe(
      "Let more workers run: on Docker Compose, start the worker profile of docker-compose.scale.yml and raise WORKER_REPLICAS; on Kubernetes, raise worker.keda.maxReplicas with KEDA, or worker.replicaCount.",
    );
    expect(check!.observedPercent).toBeUndefined();
    expect(check!.thresholdPercent).toBeUndefined();
  });

  /*
   * Critical where OneUptime Health calls a queue something to fix, its
   * oldest job an hour old (HealthThresholds, #12768): the email is marked
   * so, and told once more when a queue already told of gets there.
   */
  test("a queue whose oldest job has waited an hour is critical", () => {
    const behind: (minutes: number) => InstanceHealthCheckResult | null = (
      minutes: number,
    ): InstanceHealthCheckResult | null => {
      return evaluateWith(
        healthyFacts({
          queues: [{ queue: "Telemetry", oldestWaitingMs: minutes * MINUTE }],
        }),
        InstanceCapacityCheck.QueueBacklog,
      );
    };

    expect(behind(59)!.isCritical).toBe(false);
    expect(behind(59)!.badgeText).toBe("Capacity Warning");
    expect(behind(70)!.isCritical).toBe(true);
    expect(behind(70)!.badgeText).toBe("Capacity Critical");
    expect(behind(70)!.details[2]!.text).toBe(
      "Near the limit from 10\u00A0minutes, healthy again below 2\u00A0minutes. Critical once its oldest job has waited 1\u00A0hour: master admins are emailed again.",
    );
  });

  test("the Telemetry queue behind while the writers shed asks for more writers", () => {
    const check: InstanceHealthCheckResult | null = evaluateWith(
      healthyFacts({
        queues: [{ queue: "Telemetry", oldestWaitingMs: 14 * MINUTE }],
        isTelemetryWriterShedding: true,
      }),
      InstanceCapacityCheck.QueueBacklog,
    );

    expect(check!.remediation).toBe(
      "The telemetry writers are turning inserts away: on Docker Compose, raise TELEMETRY_WRITER_REPLICAS in config.env; on Kubernetes, raise telemetryWriter.replicaCount in the Helm values.",
    );
  });

  test("when the install cannot be told, workers, telemetry writers and PgBouncer name both Docker Compose and Kubernetes (#13030)", () => {
    const appWorkers: InstanceHealthCheckResult | null = evaluateWith(
      healthyFacts({
        installKind: ServerInstallKind.Unknown,
        queueJobsRunBy: QueueJobsRunBy.App,
        queues: [{ queue: "Worker", oldestWaitingMs: 14 * MINUTE }],
      }),
      InstanceCapacityCheck.QueueBacklog,
    );

    expect(appWorkers!.remediation).toBe(
      "The app runs the background jobs: on Docker Compose, give it more memory and CPU or start the worker profile of docker-compose.scale.yml (COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml and COMPOSE_PROFILES=worker in config.env, with DISABLE_QUEUE_WORKERS=true); on Kubernetes, raise app.replicaCount (app.keda.maxReplicas with KEDA), or turn on the worker tier (worker.enabled).",
    );

    const dedicatedWorkers: InstanceHealthCheckResult | null = evaluateWith(
      healthyFacts({
        installKind: ServerInstallKind.Unknown,
        queueJobsRunBy: QueueJobsRunBy.Workers,
        queues: [{ queue: "Worker", oldestWaitingMs: 14 * MINUTE }],
      }),
      InstanceCapacityCheck.QueueBacklog,
    );

    expect(dedicatedWorkers!.remediation).toBe(
      "Let more workers run: on Docker Compose, raise WORKER_REPLICAS or WORKER_CONCURRENCY in config.env; on Kubernetes, raise worker.keda.maxReplicas with KEDA, or worker.replicaCount.",
    );

    const criticalWorkers: InstanceHealthCheckResult | null = evaluateWith(
      healthyFacts({
        installKind: ServerInstallKind.Unknown,
        queueJobsRunBy: QueueJobsRunBy.Workers,
        criticalWorkerQueues: ["WorkerCritical"],
        queues: [{ queue: "WorkerCritical", oldestWaitingMs: 5 * MINUTE }],
      }),
      InstanceCapacityCheck.QueueBacklog,
    );

    expect(criticalWorkers!.remediation).toBe(
      "Let more critical workers run: on Docker Compose, raise CRITICAL_WORKER_REPLICAS in config.env; on Kubernetes, raise criticalWorker.keda.maxReplicas with KEDA, or criticalWorker.replicaCount.",
    );

    // Translated capacity email for an unknown install keeps both installs' settings.
    const pgResult: InstanceCapacityResult = InstanceCapacityUtil.evaluate({
      facts: healthyFacts({
        installKind: ServerInstallKind.Unknown,
        postgres: { inUse: 85, max: 100 },
      }),
    }).find((candidate: InstanceCapacityResult): boolean => {
      return candidate.check === InstanceCapacityCheck.PostgresConnections;
    })!;
    const german: InstanceHealthEmailWords = getCapacityEmailWords(
      pgResult,
      getServerTranslator("de", { readByAPerson: true }),
    );

    expect(german.remediation).toContain("Docker Compose");
    expect(german.remediation).toContain("POSTGRES_MAX_CONNECTIONS");
    expect(german.remediation).toContain("Kubernetes");
    expect(german.remediation).toContain("pgbouncer.enabled: true");
  });

  test("paging behind two minutes is told; telemetry behind five is not (#12931)", () => {
    const critical: InstanceHealthCheckResult | null = evaluateWith(
      healthyFacts({
        queues: [
          { queue: "Telemetry", oldestWaitingMs: 0 },
          { queue: "WorkerCritical", oldestWaitingMs: 2 * MINUTE },
        ],
      }),
      InstanceCapacityCheck.QueueBacklog,
    );

    expect(critical!.isBreaching).toBe(true);
    expect(critical!.subject).toContain(
      "the WorkerCritical queue's oldest job has waited 2 minutes",
    );
    expect(
      evaluateWith(
        healthyFacts({
          queues: [
            { queue: "Telemetry", oldestWaitingMs: 5 * MINUTE },
            { queue: "WorkerCritical", oldestWaitingMs: 0 },
          ],
        }),
        InstanceCapacityCheck.QueueBacklog,
      )!.isBreaching,
    ).toBe(false);
  });

  test("PostgreSQL near max_connections, critical from 90%", () => {
    const near: InstanceHealthCheckResult | null = evaluateWith(
      healthyFacts({ postgres: { inUse: 82, max: 100 } }),
      InstanceCapacityCheck.PostgresConnections,
    );
    const critical: InstanceHealthCheckResult | null = evaluateWith(
      healthyFacts({ postgres: { inUse: 95, max: 100 } }),
      InstanceCapacityCheck.PostgresConnections,
    );

    expect(near!.subject).toContain(
      "ACTION REQUIRED: PostgreSQL is near its connection limit (82% in use)",
    );
    expect(near!.remediation).toBe(
      "Turn on PgBouncer or raise PostgreSQL's connection limit: on Docker Compose, start the pgbouncer profile of docker-compose.scale.yml or raise POSTGRES_MAX_CONNECTIONS in config.env; on Kubernetes, set pgbouncer.enabled: true, lower deployment.databaseMaxOpenConnections, or raise PostgreSQL's max_connections.",
    );
    expect(near!.isCritical).toBe(false);
    expect(critical!.isCritical).toBe(true);
  });

  test("behind PgBouncer, clients waiting in its pool: the subject, the pool's setting, critical from ten seconds (#12913)", () => {
    const waitingFor: (
      maxWaitMs: number,
    ) => InstanceHealthCheckResult | null = (
      maxWaitMs: number,
    ): InstanceHealthCheckResult | null => {
      return evaluateWith(
        healthyFacts({
          installKind: ServerInstallKind.Kubernetes,
          // PostgreSQL's own count, where the pools hold it.
          postgres: { inUse: 360, max: 497 },
          pgbouncer: {
            clientsWaiting: [3, 5],
            maxWaitMs: maxWaitMs,
            serverConnections: 180,
            poolSize: 180,
          },
        }),
        InstanceCapacityCheck.PostgresConnections,
      );
    };
    const near: InstanceHealthCheckResult | null = waitingFor(2500);
    const critical: InstanceHealthCheckResult | null = waitingFor(12 * 1000);

    expect(near!.isBreaching).toBe(true);
    expect(near!.isCritical).toBe(false);
    expect(near!.subject).toContain(
      "ACTION REQUIRED: Statements wait in PgBouncer for a PostgreSQL connection (the longest for 3 seconds)",
    );
    expect(near!.breachMessage).toBe(
      "PostgreSQL connections: near the limit. Clients wait in PgBouncer for a connection to PostgreSQL, the longest for 3 seconds. Its pool holds 180 of the 180 connections it may open.",
    );
    expect(near!.remediation).toBe(
      "Give PgBouncer's pool more connections: raise pgbouncer.defaultPoolSize and pgbouncer.maxDbConnections together with PostgreSQL's max_connections, and run helm upgrade. Or give PostgreSQL more CPU, so each statement holds its connection for less time.",
    );
    // Judged by the wait, not by a share of a limit.
    expect(near!.observedPercent).toBeUndefined();
    expect(near!.thresholdPercent).toBeUndefined();
    expect(critical!.isCritical).toBe(true);
  });

  test("behind PgBouncer, full pools with no client waiting are clear, and nothing says to turn PgBouncer on (#12913)", () => {
    const check: InstanceHealthCheckResult | null = evaluateWith(
      healthyFacts({
        installKind: ServerInstallKind.DockerCompose,
        postgres: { inUse: 200, max: 497 },
        pgbouncer: {
          clientsWaiting: [0, 0],
          maxWaitMs: 0,
          serverConnections: 200,
          poolSize: 200,
        },
      }),
      InstanceCapacityCheck.PostgresConnections,
    );

    expect(check!.isBreaching).toBe(false);
    expect(check!.resolvedMessage).toBe(
      "PostgreSQL connections: healthy again. No client waits in PgBouncer for a connection to PostgreSQL. Its pool holds 200 of the 200 connections it may open.",
    );
    expect(check!.remediation).toBe(
      "Give PgBouncer's pool more connections: raise PGBOUNCER_DEFAULT_POOL_SIZE and PGBOUNCER_MAX_DB_CONNECTIONS in config.env together with POSTGRES_MAX_CONNECTIONS. Or give PostgreSQL more CPU, so each statement holds its connection for less time.",
    );
    expect(check!.remediation).not.toMatch(/turn on pgbouncer/i);
  });

  test("PostgreSQL's disk near its limit, critical from 90%, and the setting where its volume is (#12766)", () => {
    const diskAt: (
      percent: number,
      source: PostgresVolumeSource,
    ) => InstanceHealthCheckResult | null = (
      percent: number,
      source: PostgresVolumeSource,
    ): InstanceHealthCheckResult | null => {
      return evaluateWith(
        healthyFacts({
          postgresDisk: {
            totalBytes: 100 * GB,
            usedBytes: percent * GB,
            source: source,
          },
        }),
        InstanceCapacityCheck.PostgresDisk,
      );
    };
    const near: InstanceHealthCheckResult | null = diskAt(
      84,
      PostgresVolumeSource.Chart,
    );
    const critical: InstanceHealthCheckResult | null = diskAt(
      93,
      PostgresVolumeSource.Cnpg,
    );

    expect(near!.isBreaching).toBe(true);
    expect(near!.isCritical).toBe(false);
    expect(near!.subject).toContain(
      "ACTION REQUIRED: PostgreSQL's disk is near its limit (84% used)",
    );
    expect(near!.breachMessage).toBe(
      "PostgreSQL disk: near the limit. PostgreSQL's volume is 84% full: 84\u00A0GB of 100\u00A0GB used, by its databases and WAL.",
    );
    expect(near!.remediation).toBe(
      "Give PostgreSQL more disk: raise postgresql.primary.persistence.size in the Helm values and run helm upgrade. Its volume grows in place when its StorageClass allows volume expansion.",
    );
    expect(critical!.isCritical).toBe(true);
    expect(critical!.subject).toContain(
      "ACTION REQUIRED: PostgreSQL's disk is almost full (93% used)",
    );
    expect(critical!.remediation).toContain(
      "postgresOperator.cnpg.persistence.size",
    );
  });

  test("PostgreSQL's disk of a size the install does not tell has nothing left to measure: an open notification resolves (#12766)", () => {
    const check: InstanceHealthCheckResult | null = evaluateWith(
      healthyFacts({ postgresDisk: { totalBytes: null, usedBytes: null } }),
      InstanceCapacityCheck.PostgresDisk,
    );

    expect(check!.badgeText).toBe("Not Applicable");
    expect(check!.resolvedMessage).toBe(
      "The PostgreSQL disk capacity notification was resolved: This install does not tell the size of PostgreSQL's volume.",
    );
  });

  test("ClickHouse's disk near its limit: its fullest disk, its line, and the setting for the server's install", () => {
    const near: InstanceHealthCheckResult | null = evaluateWith(
      healthyFacts({
        clickhouseDisks: [
          {
            host: "chi-oneuptime-0-0",
            diskName: "default",
            usedBytes: 81 * GB,
            totalBytes: 100 * GB,
          },
        ],
        installKind: ServerInstallKind.Kubernetes,
      }),
      InstanceCapacityCheck.ClickhouseDisk,
    );

    expect(near!.isBreaching).toBe(true);
    expect(near!.isCritical).toBe(false);
    expect(near!.subject).toContain(
      "ACTION REQUIRED: ClickHouse's disk is near its limit (81% used)",
    );
    expect(near!.details[1]!.text).toBe(
      "ClickHouse's disk default on chi-oneuptime-0-0 is 81% full: 81 GB of 100 GB used.",
    );
    // And by when it fills (#12799), which this disk was not forecast to: a count kept with its word.
    expect(near!.details[2]!.text).toBe(
      "Near the limit from 80%, healthy again below 75%. Critical from 90%: master admins are emailed again, and sent an outage notification by push and SMS. Near the limit too once it is forecast to fill within 14\u00A0days; within 3\u00A0days, master admins are emailed again.",
    );
    expect(near!.remediation).toBe(
      // Where on the ClickHouse page pruning is (FixPagesShowWhatTheyName, #12791).
      "Give ClickHouse more disk: raise clickhouse.persistence.size in the Helm values (clickhouseOperator.altinity.persistence.size with the Altinity operator) and run helm upgrade. Or keep less telemetry: lower its retention, or turn on automatic pruning under ClickHouse capacity policy on the ClickHouse page.",
    );
    expect(near!.observedPercent).toBe(81);
    expect(near!.thresholdPercent).toBe(80);

    const critical: InstanceHealthCheckResult | null = evaluateWith(
      clickhouseDiskAt(93),
      InstanceCapacityCheck.ClickhouseDisk,
    );

    expect(critical!.isCritical).toBe(true);
    expect(critical!.badgeText).toBe("Capacity Critical");
    expect(critical!.subject).toContain(
      "ACTION REQUIRED: ClickHouse's disk is almost full (93% used)",
    );
  });

  test("ClickHouse's disk forecast to fill within two weeks is near its limit however full, and says when (#12799)", () => {
    const filling: InstanceHealthCheckResult | null = evaluateWith(
      clickhouseDiskFillingIn(6),
      InstanceCapacityCheck.ClickhouseDisk,
    );

    expect(filling!.isBreaching).toBe(true);
    expect(filling!.isCritical).toBe(false);
    expect(filling!.subject).toContain(
      "ACTION REQUIRED: ClickHouse's disk fills in about 6\u00A0days (40% used)",
    );

    const fillsAround: string = OneUptimeDate.getDateAsLocalDayMonthYearString(
      new Date(now.getTime() + 6 * 24 * 60 * MINUTE),
    );

    expect(filling!.details[2]).toEqual({
      title: "When it runs out:",
      text: `At 10\u00A0GB a day, it fills in about 6\u00A0days, around ${fillsAround}.`,
    });
    // Its limit and its setting follow, as without a forecast.
    expect(filling!.details[3]!.title).toBe("Its limit:");
    expect(filling!.details[4]!.title).toBe("The setting to change:");
    expect(filling!.remediation).toBe(filling!.details[4]!.text);
    // The log's record keeps English's plain spaces, as stored records do.
    expect(filling!.breachMessage).toBe(
      `ClickHouse disk: near the limit. ClickHouse's disk default on chi-oneuptime-0-0 is 40% full: 40\u00A0GB of 100\u00A0GB used. At 10\u00A0GB a day, it fills in about 6 days, around ${fillsAround}.`,
    );

    // Within three days: critical, so the master admins are told again.
    const soon: InstanceHealthCheckResult | null = evaluateWith(
      clickhouseDiskFillingIn(2),
      InstanceCapacityCheck.ClickhouseDisk,
    );

    expect(soon!.isCritical).toBe(true);
    expect(soon!.badgeText).toBe("Capacity Critical");
    expect(soon!.subject).toContain(
      "ACTION REQUIRED: ClickHouse's disk fills in about 2\u00A0days (40% used)",
    );

    // Already critically full: how full it is says more.
    expect(
      evaluateWith(
        clickhouseDiskFillingIn(2, 93),
        InstanceCapacityCheck.ClickhouseDisk,
      )!.subject,
    ).toContain("ACTION REQUIRED: ClickHouse's disk is almost full (93% used)");

    // Three weeks out: healthy.
    expect(
      evaluateWith(
        clickhouseDiskFillingIn(21),
        InstanceCapacityCheck.ClickhouseDisk,
      )!.isBreaching,
    ).toBe(false);
  });

  test("ClickHouse's disks that could not be read hold the stream", () => {
    expect(
      evaluateWith(
        healthyFacts({ clickhouseDisks: null }),
        InstanceCapacityCheck.ClickhouseDisk,
        true,
      ),
    ).toBeNull();
  });

  test("a global probe falling behind, by its name", () => {
    const check: InstanceHealthCheckResult | null = evaluateWith(
      healthyFacts({
        probes: [
          {
            probeId: "probe-eu",
            probeName: "Probe EU",
            monitors: 100,
            late: 12,
          },
        ],
      }),
      InstanceCapacityCheck.ProbeBacklog,
    );

    expect(check!.subject).toContain(
      "ACTION REQUIRED: Global probe Probe EU is falling behind its monitors (12% late)",
    );
    expect(check!.details[1]!.text).toBe(
      "Probe EU is more than 5\u00A0minutes late on 12% of its monitors: 12 of 100.",
    );
    expect(check!.remediation).toBe(
      "Run more replicas of the probe, or let it check more monitors at once: raise its replicaCount, monitoringWorkers or monitorFetchLimit in the Helm values. On Docker Compose, raise GLOBAL_PROBE_1_MONITORING_WORKERS if GLOBAL_PROBE_1_NAME is the probe's name, or GLOBAL_PROBE_2_MONITORING_WORKERS if GLOBAL_PROBE_2_NAME is.",
    );
  });

  test("a healthy check is clear, with the words its Resolved row keeps", () => {
    const check: InstanceHealthCheckResult | null = evaluateWith(
      healthyFacts(),
      InstanceCapacityCheck.PostgresConnections,
      true,
    );

    expect(check!.isBreaching).toBe(false);
    expect(check!.resolvedMessage).toBe(
      "PostgreSQL connections: healthy again. PostgreSQL has 20% of its connections in use: 20 of 100.",
    );
  });

  test("a check that could not read its datastore is null: the stream holds", () => {
    expect(
      evaluateWith(
        healthyFacts({ postgres: null }),
        InstanceCapacityCheck.PostgresConnections,
        true,
      ),
    ).toBeNull();
    expect(
      evaluateWith(
        healthyFacts({ probes: [], hasGlobalProbes: true }),
        InstanceCapacityCheck.ProbeBacklog,
        true,
      ),
    ).toBeNull();
  });

  test("a server with no global probe at all has nothing left to measure: an open notification resolves", () => {
    const check: InstanceHealthCheckResult | null = evaluateWith(
      healthyFacts({ probes: [], hasGlobalProbes: false }),
      InstanceCapacityCheck.ProbeBacklog,
      true,
    );

    expect(check!.isBreaching).toBe(false);
    expect(check!.badgeText).toBe("Not Applicable");
    expect(check!.resolvedMessage).toBe(
      "The Global probes capacity notification was resolved: No global probe is connected.",
    );
  });
});

describe("whether a check was near its limit before", () => {
  test("is whether its stream's notification is open, told or being told", () => {
    const status: (value: InstanceHealthLogStatus | null) => boolean = (
      value: InstanceHealthLogStatus | null,
    ): boolean => {
      return isCapacityNotificationOpen(
        value
          ? makeLog(
              InstanceHealthLogEventType.ValkeyCapacityNotification,
              value,
            )
          : null,
      );
    };

    expect(status(InstanceHealthLogStatus.NotificationActive)).toBe(true);
    expect(status(InstanceHealthLogStatus.Running)).toBe(true);
    expect(status(InstanceHealthLogStatus.Failed)).toBe(true);
    expect(status(InstanceHealthLogStatus.Resolved)).toBe(false);
    expect(status(null)).toBe(false);
  });

  test("each check by its own stream", () => {
    const logs: InstanceCapacityLatestLogs = {
      [InstanceCapacityCheck.ValkeyMemory]: makeLog(
        InstanceHealthLogEventType.ValkeyCapacityNotification,
        InstanceHealthLogStatus.NotificationActive,
      ),
      [InstanceCapacityCheck.QueueBacklog]: null,
      [InstanceCapacityCheck.PostgresConnections]: makeLog(
        InstanceHealthLogEventType.PostgresConnectionCapacityNotification,
        InstanceHealthLogStatus.Resolved,
      ),
      [InstanceCapacityCheck.PostgresDisk]: makeLog(
        InstanceHealthLogEventType.PostgresDiskCapacityNotification,
        InstanceHealthLogStatus.NotificationActive,
      ),
      [InstanceCapacityCheck.ClickhouseDisk]: makeLog(
        InstanceHealthLogEventType.ClickHouseCapacityNotification,
        InstanceHealthLogStatus.NotificationActive,
      ),
      [InstanceCapacityCheck.ProbeBacklog]: null,
    };

    expect(getNearLimitBefore(logs)).toEqual({
      [InstanceCapacityCheck.ValkeyMemory]: true,
      [InstanceCapacityCheck.QueueBacklog]: false,
      [InstanceCapacityCheck.PostgresConnections]: false,
      [InstanceCapacityCheck.PostgresDisk]: true,
      [InstanceCapacityCheck.ClickhouseDisk]: true,
      [InstanceCapacityCheck.ProbeBacklog]: false,
    });
  });

  test("each check has a stream of its own", () => {
    expect(new Set(Object.values(INSTANCE_CAPACITY_EVENT_TYPES)).size).toBe(6);
  });

  test("PostgreSQL's disk has a stream apart from the Enterprise storage check's (#12766)", () => {
    expect(
      INSTANCE_CAPACITY_EVENT_TYPES[InstanceCapacityCheck.PostgresDisk],
    ).toBe(InstanceHealthLogEventType.PostgresDiskCapacityNotification);
  });

  test("ClickHouse's disk keeps the stream its notification always had, so one open on upgrade is not sent again", () => {
    expect(
      INSTANCE_CAPACITY_EVENT_TYPES[InstanceCapacityCheck.ClickhouseDisk],
    ).toBe(InstanceHealthLogEventType.ClickHouseCapacityNotification);
  });
});

describe("InstanceHealth:EvaluateInstanceCapacity", () => {
  let createSpy: jest.SpyInstance;
  let updateSpy: jest.SpyInstance;
  let userSpy: jest.SpyInstance;
  let mailSpy: jest.SpyInstance;
  let recordSamplesSpy: jest.SpyInstance;

  beforeEach(() => {
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(now);
    // The hourly samples (#12799): kept by their own tests, stood in here.
    recordSamplesSpy = jest
      .spyOn(InstanceCapacitySamples, "recordInstanceCapacitySamples")
      .mockResolvedValue(0);
    jest.spyOn(OneUptimeDate, "getSomeMinutesAfter").mockReturnValue(later);
    jest.spyOn(logger, "error").mockImplementation((): void => {});
    jest.spyOn(logger, "warn").mockImplementation((): void => {});

    createSpy = jest
      .spyOn(InstanceHealthLogService, "create")
      .mockImplementation(
        async (
          createBy: CreateBy<InstanceHealthLog>,
        ): Promise<InstanceHealthLog> => {
          createBy.data.id = new ObjectID("created-log");
          return createBy.data;
        },
      );
    updateSpy = jest
      .spyOn(InstanceHealthLogService, "updateOneById")
      .mockResolvedValue(undefined as never);
    userSpy = jest
      .spyOn(UserService, "findBy")
      .mockResolvedValue([makeAdmin("admin-1", "admin@example.com")] as never);
    mailSpy = jest.spyOn(MailService, "sendMail").mockResolvedValue({
      isSuccess: (): boolean => {
        return true;
      },
    } as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
    readFactsMock.mockReset();
  });

  test("a healthy server records nothing and emails nobody", async () => {
    readFactsMock.mockResolvedValue(healthyFacts());
    useLatestLogs();

    await evaluateInstanceCapacity();

    expect(createSpy).not.toHaveBeenCalled();
    expect(mailSpy).not.toHaveBeenCalled();
  });

  /*
   * Each master admin in the language on their account (#12803): the
   * email's words are written in it, and the email is sent in it, so its
   * template's own sentences are too.
   */
  test("each master admin is emailed in the language on their account", async () => {
    readFactsMock.mockResolvedValue(valkeyUsing(2.9 * GB, 4 * GB));
    useLatestLogs();
    userSpy.mockResolvedValue([
      makeAdmin("admin-1", "admin@example.com"),
      makeAdmin("admin-2", "admin-de@example.com", "de"),
    ] as never);

    await evaluateInstanceCapacity();

    expect(mailSpy).toHaveBeenCalledTimes(2);

    const mails: Array<{
      toEmail: Email;
      subject: string;
      language?: string;
      vars: Record<string, string>;
    }> = mailSpy.mock.calls.map(
      (
        call: Array<unknown>,
      ): {
        toEmail: Email;
        subject: string;
        language?: string;
        vars: Record<string, string>;
      } => {
        return call[0] as {
          toEmail: Email;
          subject: string;
          language?: string;
          vars: Record<string, string>;
        };
      },
    );

    expect(
      mails.map((mail: { toEmail: Email; language?: string }): unknown => {
        return [mail.toEmail.toString(), mail.language];
      }),
    ).toEqual([
      ["admin@example.com", "en"],
      ["admin-de@example.com", "de"],
    ]);

    const result: InstanceCapacityResult = InstanceCapacityUtil.evaluate({
      facts: valkeyUsing(2.9 * GB, 4 * GB),
    }).find((candidate: InstanceCapacityResult): boolean => {
      return candidate.check === InstanceCapacityCheck.ValkeyMemory;
    })!;
    const german: InstanceHealthEmailWords = getCapacityEmailWords(
      result,
      getServerTranslator("de", { readByAPerson: true }),
    );

    expect(mails[1]!.subject).toBe(german.subject);
    expect(mails[1]!.vars["badgeText"]).toBe(german.badgeText);
    expect(mails[1]!.vars["detail1Title"]).toBe(german.details[0]!.title);
    expect(mails[1]!.vars["remediation"]).toBe(german.remediation);
  });

  test("its every word goes through the reader's translator", () => {
    const result: InstanceCapacityResult = InstanceCapacityUtil.evaluate({
      facts: valkeyUsing(2.9 * GB, 4 * GB),
    }).find((candidate: InstanceCapacityResult): boolean => {
      return candidate.check === InstanceCapacityCheck.ValkeyMemory;
    })!;
    // A language that words every sentence, marked so none can pass unread.
    const marked: Translator = createTranslator((text: string): string => {
      return `[${text}]`;
    }, "de");
    const words: InstanceHealthEmailWords = getCapacityEmailWords(
      result,
      marked,
    );

    // The subject, and the "on <host>" around it where the server has a host.
    expect(words.subject.startsWith("[")).toBe(true);
    expect(words.subject).toContain("[ACTION REQUIRED: ");
    expect(words.badgeText).toBe("[Capacity Warning]");
    expect(words.healthPageButtonText).toBe("[View Capacity]");

    for (const detail of words.details) {
      expect(detail.title.startsWith("[")).toBe(true);
      expect(detail.text.startsWith("[")).toBe(true);
    }
  });

  test("a limit getting near is told once: a pending row, the email, then active", async () => {
    readFactsMock.mockResolvedValue(valkeyUsing(2.9 * GB, 4 * GB));
    useLatestLogs();

    await evaluateInstanceCapacity();

    expect(statusesCreated(createSpy)).toEqual([
      [
        InstanceHealthLogEventType.ValkeyCapacityNotification,
        InstanceHealthLogStatus.Running,
      ],
    ]);
    expect(mailSpy).toHaveBeenCalledTimes(1);

    const mail: {
      toEmail: Email;
      templateType: EmailTemplateType;
      subject: string;
      vars: Record<string, string>;
    } = mailSpy.mock.calls[0][0];

    expect(mail.templateType).toBe(EmailTemplateType.InstanceCapacityWarning);
    expect(mail.toEmail.toString()).toBe("admin@example.com");
    expect(mail.subject).toContain("Valkey is near its memory limit");
    expect(mail.vars["detail1Title"]).toBe("What is running out:");
    expect(mail.vars["detail1Text"]).toBe("Valkey memory");
    expect(mail.vars["detail2Text"]).toContain("72.5%");
    expect(mail.vars["remediation"]).toContain(
      "valkey.master.resources.limits.memory",
    );
    expect(mail.vars["healthPageButtonText"]).toBe("View Capacity");
    expect(mail.vars["badgeType"]).toBe("warning");

    expect(updateSpy).toHaveBeenCalledTimes(1);
    expect(updateSpy.mock.calls[0][0].data.status).toBe(
      InstanceHealthLogStatus.NotificationActive,
    );
  });

  test("a limit still near is not told again", async () => {
    readFactsMock.mockResolvedValue(valkeyUsing(3 * GB, 4 * GB));
    useLatestLogs({
      [InstanceHealthLogEventType.ValkeyCapacityNotification]:
        InstanceHealthLogStatus.NotificationActive,
    });

    await evaluateInstanceCapacity();

    expect(createSpy).not.toHaveBeenCalled();
    expect(mailSpy).not.toHaveBeenCalled();
  });

  test("hysteresis: once near, a value between the lines holds; below the lower line, it resolves", async () => {
    useLatestLogs({
      [InstanceHealthLogEventType.ValkeyCapacityNotification]:
        InstanceHealthLogStatus.NotificationActive,
    });

    // 65%: below where it got near (70%), above where it is healthy (60%).
    readFactsMock.mockResolvedValue(valkeyUsing(65, 100));
    await evaluateInstanceCapacity();
    expect(createSpy).not.toHaveBeenCalled();

    readFactsMock.mockResolvedValue(valkeyUsing(55, 100));
    await evaluateInstanceCapacity();

    expect(statusesCreated(createSpy)).toEqual([
      [
        InstanceHealthLogEventType.ValkeyCapacityNotification,
        InstanceHealthLogStatus.Resolved,
      ],
    ]);

    // And the master admins it told are told it is over (#12788).
    expect(mailSpy).toHaveBeenCalledTimes(1);

    const over: {
      templateType: EmailTemplateType;
      subject: string;
      vars: Record<string, string>;
    } = mailSpy.mock.calls[0][0];

    expect(over.templateType).toBe(EmailTemplateType.SimpleMessage);
    expect(over.subject).toContain("Healthy again: Valkey memory");
    expect(over.vars["message"]).toContain("Valkey memory: healthy again.");
  });

  // #12788: the email that says it is over says how long it lasted, and where to look.
  test("a limit healthy again is emailed with how long it was near", async () => {
    jest
      .spyOn(InstanceHealthLogService, "findOneBy")
      .mockImplementation((async (
        findBy: FindOneBy<InstanceHealthLog>,
      ): Promise<InstanceHealthLog | null> => {
        const eventType: InstanceHealthLogEventType = (
          findBy.query as { eventType: InstanceHealthLogEventType }
        ).eventType;

        if (
          eventType !== InstanceHealthLogEventType.ValkeyCapacityNotification
        ) {
          return null;
        }

        const open: InstanceHealthLog = makeLog(
          eventType,
          InstanceHealthLogStatus.NotificationActive,
        );
        open.metadata = {
          incidentStartedAt: new Date(
            now.getTime() - 185 * MINUTE,
          ).toISOString(),
        };
        return open;
      }) as never);
    readFactsMock.mockResolvedValue(valkeyUsing(40, 100));

    await evaluateInstanceCapacity();

    expect(mailSpy).toHaveBeenCalledTimes(1);
    // Its figure held to its unit, as a mail client shows it (#12803).
    expect(mailSpy.mock.calls[0][0].vars["message"]).toContain(
      "It lasted 3\u00A0hours.",
    );
    // What the Resolved row says: the master admins were told it is over.
    expect(updateSpy).toHaveBeenCalledTimes(1);
    expect(
      updateSpy.mock.calls[0][0].data.metadata["resolvedEmailDelivered"],
    ).toBe(true);
  });

  // #12788: one condition, one email - not again where the Enterprise Edition's told it.
  test("a limit near that the Enterprise Edition's own email told is noted, not emailed again", async () => {
    readFactsMock.mockResolvedValue(valkeyUsing(2.9 * GB, 4 * GB));
    useLatestLogs({
      [InstanceHealthLogEventType.RedisMemoryNotification]:
        InstanceHealthLogStatus.NotificationActive,
    });

    await evaluateInstanceCapacity();

    expect(statusesCreated(createSpy)).toEqual([
      [
        InstanceHealthLogEventType.ValkeyCapacityNotification,
        InstanceHealthLogStatus.NotificationActive,
      ],
    ]);
    expect(createSpy.mock.calls[0][0].data.metadata["toldElsewhere"]).toBe(
      true,
    );
    expect(mailSpy).not.toHaveBeenCalled();
  });

  test("and a value between the lines never raises one that was not open", async () => {
    readFactsMock.mockResolvedValue(valkeyUsing(65, 100));
    useLatestLogs();

    await evaluateInstanceCapacity();

    expect(createSpy).not.toHaveBeenCalled();
    expect(mailSpy).not.toHaveBeenCalled();
  });

  test("a datastore that cannot be read holds an open notification: no false clear, no false alarm", async () => {
    readFactsMock.mockResolvedValue(
      healthyFacts({
        valkey: [],
        queues: INSTANCE_CAPACITY_QUEUES.map((queue: string) => {
          return { queue, oldestWaitingMs: null };
        }),
        postgres: null,
        postgresDisk: null,
        clickhouseDisks: null,
        probes: null,
        hasGlobalProbes: null,
      }),
    );
    useLatestLogs({
      [InstanceHealthLogEventType.ValkeyCapacityNotification]:
        InstanceHealthLogStatus.NotificationActive,
      [InstanceHealthLogEventType.QueueBacklogNotification]:
        InstanceHealthLogStatus.NotificationActive,
      [InstanceHealthLogEventType.PostgresConnectionCapacityNotification]:
        InstanceHealthLogStatus.NotificationActive,
      [InstanceHealthLogEventType.PostgresDiskCapacityNotification]:
        InstanceHealthLogStatus.NotificationActive,
      [InstanceHealthLogEventType.ClickHouseCapacityNotification]:
        InstanceHealthLogStatus.NotificationActive,
      [InstanceHealthLogEventType.ProbeBacklogNotification]:
        InstanceHealthLogStatus.NotificationActive,
    });

    await evaluateInstanceCapacity();

    expect(createSpy).not.toHaveBeenCalled();
    expect(mailSpy).not.toHaveBeenCalled();
  });

  test("one check whose email cannot be sent does not keep the others from being told", async () => {
    readFactsMock.mockResolvedValue(
      healthyFacts({
        valkey: [
          {
            instance: InstanceCapacityValkey.Valkey,
            usedBytes: 80,
            maxBytes: 100,
          },
        ],
        postgres: { inUse: 85, max: 100 },
      }),
    );
    useLatestLogs();
    userSpy
      .mockRejectedValueOnce(new Error("connection terminated"))
      .mockResolvedValue([makeAdmin("admin-1", "admin@example.com")] as never);

    await evaluateInstanceCapacity();

    // Both streams got their pending row; the second one was emailed.
    expect(statusesCreated(createSpy)).toEqual([
      [
        InstanceHealthLogEventType.ValkeyCapacityNotification,
        InstanceHealthLogStatus.Running,
      ],
      [
        InstanceHealthLogEventType.PostgresConnectionCapacityNotification,
        InstanceHealthLogStatus.Running,
      ],
    ]);
    expect(mailSpy).toHaveBeenCalledTimes(1);
    expect(
      updateSpy.mock.calls.map((call: Array<any>) => {
        return call[0].data.status;
      }),
    ).toEqual([
      InstanceHealthLogStatus.Failed,
      InstanceHealthLogStatus.NotificationActive,
    ]);
  });

  test("ClickHouse's disk at 81% emails the master admins, on its own stream (#12783)", async () => {
    readFactsMock.mockResolvedValue(clickhouseDiskAt(81));
    useLatestLogs();

    await evaluateInstanceCapacity();

    expect(statusesCreated(createSpy)).toEqual([
      [
        InstanceHealthLogEventType.ClickHouseCapacityNotification,
        InstanceHealthLogStatus.Running,
      ],
    ]);
    expect(mailSpy).toHaveBeenCalledTimes(1);
    expect(mailSpy.mock.calls[0][0].subject).toContain(
      "ClickHouse's disk is near its limit (81% used)",
    );
    // What it told is kept, so a disk that turns critical is told once more.
    expect(createSpy.mock.calls[0][0].data.metadata).toMatchObject({
      notifiedAsCritical: false,
    });
  });

  test("ClickHouse's disk at 40% forecast to fill in about 6 days emails the master admins, saying when (#12799)", async () => {
    readFactsMock.mockResolvedValue(clickhouseDiskFillingIn(6));
    useLatestLogs();

    await evaluateInstanceCapacity();

    expect(statusesCreated(createSpy)).toEqual([
      [
        InstanceHealthLogEventType.ClickHouseCapacityNotification,
        InstanceHealthLogStatus.Running,
      ],
    ]);
    expect(mailSpy).toHaveBeenCalledTimes(1);

    const mail: { subject: string; vars: Record<string, string> } =
      mailSpy.mock.calls[0][0];

    expect(mail.subject).toContain(
      "ClickHouse's disk fills in about 6\u00A0days (40% used)",
    );
    expect(mail.vars["detail3Title"]).toBe("When it runs out:");
    expect(mail.vars["detail3Text"]).toContain("it fills in about 6\u00A0days");
    expect(mail.vars["badgeType"]).toBe("warning");
  });

  test("keeps how close each limit is, for its trend and forecast (#12799)", async () => {
    const facts: InstanceCapacityFacts = healthyFacts();

    readFactsMock.mockResolvedValue(facts);
    useLatestLogs();

    await evaluateInstanceCapacity();

    expect(recordSamplesSpy).toHaveBeenCalledWith({ facts, now });
  });

  test("a sample that cannot be kept costs no email", async () => {
    recordSamplesSpy.mockRejectedValue(new Error("connection terminated"));
    readFactsMock.mockResolvedValue(clickhouseDiskAt(81));
    useLatestLogs();

    await evaluateInstanceCapacity();

    expect(mailSpy).toHaveBeenCalledTimes(1);
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining("could not keep the capacity samples"),
    );
  });

  test("near its limit, then critical: told once more, and only once", async () => {
    readFactsMock.mockResolvedValue(clickhouseDiskAt(92));
    useLatestLogRows({
      [InstanceHealthLogEventType.ClickHouseCapacityNotification]: toldLog(
        InstanceHealthLogEventType.ClickHouseCapacityNotification,
        { notifiedAsCritical: false },
      ),
    });

    await evaluateInstanceCapacity();

    expect(statusesCreated(createSpy)).toEqual([
      [
        InstanceHealthLogEventType.ClickHouseCapacityNotification,
        InstanceHealthLogStatus.Running,
      ],
    ]);

    const row: InstanceHealthLog = createSpy.mock.calls[0][0].data;

    expect(row.message).toContain(
      "It is critical now, so the master admins are told again.",
    );
    expect(row.metadata).toMatchObject({ notifiedAsCritical: true });
    expect(mailSpy).toHaveBeenCalledTimes(1);
    expect(mailSpy.mock.calls[0][0].subject).toContain(
      "ClickHouse's disk is almost full (92% used)",
    );
    expect(mailSpy.mock.calls[0][0].vars["badgeType"]).toBe("critical");

    // Told critical: nothing more while it stays so.
    createSpy.mockClear();
    mailSpy.mockClear();
    useLatestLogRows({
      [InstanceHealthLogEventType.ClickHouseCapacityNotification]: toldLog(
        InstanceHealthLogEventType.ClickHouseCapacityNotification,
        { notifiedAsCritical: true },
      ),
    });

    await evaluateInstanceCapacity();

    expect(createSpy).not.toHaveBeenCalled();
    expect(mailSpy).not.toHaveBeenCalled();
  });

  test("PostgreSQL turning critical while told near is told once more too", async () => {
    readFactsMock.mockResolvedValue(
      healthyFacts({ postgres: { inUse: 95, max: 100 } }),
    );
    useLatestLogRows({
      [InstanceHealthLogEventType.PostgresConnectionCapacityNotification]:
        toldLog(
          InstanceHealthLogEventType.PostgresConnectionCapacityNotification,
          { notifiedAsCritical: false },
        ),
    });

    await evaluateInstanceCapacity();

    expect(statusesCreated(createSpy)).toEqual([
      [
        InstanceHealthLogEventType.PostgresConnectionCapacityNotification,
        InstanceHealthLogStatus.Running,
      ],
    ]);
    expect(mailSpy).toHaveBeenCalledTimes(1);
  });

  test("a notification open from before this release is taken as told: an upgrade emails no one twice", async () => {
    readFactsMock.mockResolvedValue(
      healthyFacts({
        ...clickhouseDiskAt(95),
        postgres: { inUse: 95, max: 100 },
      }),
    );
    useLatestLogRows({
      // The old ClickHouse job's row, and a capacity row from before #12783.
      [InstanceHealthLogEventType.ClickHouseCapacityNotification]: toldLog(
        InstanceHealthLogEventType.ClickHouseCapacityNotification,
        { usedPercent: 85 },
      ),
      [InstanceHealthLogEventType.PostgresConnectionCapacityNotification]:
        toldLog(
          InstanceHealthLogEventType.PostgresConnectionCapacityNotification,
        ),
    });

    await evaluateInstanceCapacity();

    expect(createSpy).not.toHaveBeenCalled();
    expect(mailSpy).not.toHaveBeenCalled();
  });

  test("ClickHouse's disk notification turned off: nothing is sent, and one open is resolved", async () => {
    readFactsMock.mockResolvedValue(clickhouseDiskAt(95, false));
    useLatestLogs();

    await evaluateInstanceCapacity();

    expect(createSpy).not.toHaveBeenCalled();
    expect(mailSpy).not.toHaveBeenCalled();

    // One that was open when it was turned off.
    useLatestLogs({
      [InstanceHealthLogEventType.ClickHouseCapacityNotification]:
        InstanceHealthLogStatus.NotificationActive,
    });

    await evaluateInstanceCapacity();

    expect(statusesCreated(createSpy)).toEqual([
      [
        InstanceHealthLogEventType.ClickHouseCapacityNotification,
        InstanceHealthLogStatus.Resolved,
      ],
    ]);
    expect(createSpy.mock.calls[0][0].data.metadata).toEqual({
      resolutionReason: "NotificationsDisabled",
    });
    expect(mailSpy).not.toHaveBeenCalled();
  });

  test("the switch is ClickHouse's disk's alone: every other limit is always told", () => {
    const off: InstanceCapacityFacts = clickhouseDiskAt(95, false);

    for (const check of Object.values(InstanceCapacityCheck)) {
      expect([check, isCapacityNotificationOn(check, off)]).toEqual([
        check,
        check !== InstanceCapacityCheck.ClickhouseDisk,
      ]);
    }

    // A server that could not read the switch keeps it on.
    expect(
      isCapacityNotificationOn(
        InstanceCapacityCheck.ClickhouseDisk,
        healthyFacts({ clickhouseDiskSettings: undefined }),
      ),
    ).toBe(true);
  });

  test("a log it cannot read stops the job before it emails anyone", async () => {
    readFactsMock.mockResolvedValue(valkeyUsing(90, 100));
    jest
      .spyOn(InstanceHealthLogService, "findOneBy")
      .mockRejectedValue(new Error("connection terminated"));

    await expect(evaluateInstanceCapacity()).rejects.toThrow(
      "connection terminated",
    );
    expect(mailSpy).not.toHaveBeenCalled();
    expect(createSpy).not.toHaveBeenCalled();
  });
});

describe("the page's answer", () => {
  beforeEach(() => {
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(now);
    jest.spyOn(logger, "warn").mockImplementation((): void => {});
  });

  afterEach(() => {
    jest.restoreAllMocks();
    readFactsMock.mockReset();
  });

  test("is every check now, judged with the log's history", async () => {
    readFactsMock.mockResolvedValue(valkeyUsing(65, 100));
    useLatestLogs({
      [InstanceHealthLogEventType.ValkeyCapacityNotification]:
        InstanceHealthLogStatus.NotificationActive,
    });

    const answer: InstanceCapacityAnswer = await getInstanceCapacityAnswer();

    expect(answer.checkedAt).toBe(now.toISOString());
    expect(
      answer.results.map((result: InstanceCapacityResult) => {
        return [result.check, result.state];
      }),
    ).toEqual([
      [InstanceCapacityCheck.ValkeyMemory, InstanceCapacityState.NearLimit],
      [InstanceCapacityCheck.QueueBacklog, InstanceCapacityState.Healthy],
      [
        InstanceCapacityCheck.PostgresConnections,
        InstanceCapacityState.Healthy,
      ],
      [InstanceCapacityCheck.PostgresDisk, InstanceCapacityState.Healthy],
      [InstanceCapacityCheck.ClickhouseDisk, InstanceCapacityState.Healthy],
      [InstanceCapacityCheck.ProbeBacklog, InstanceCapacityState.Healthy],
    ]);
  });

  test("still answers when the log cannot be read, judged without it", async () => {
    readFactsMock.mockResolvedValue(valkeyUsing(65, 100));
    jest
      .spyOn(InstanceHealthLogService, "findOneBy")
      .mockRejectedValue(new Error("connection terminated"));

    const answer: InstanceCapacityAnswer = await getInstanceCapacityAnswer();

    expect(answer.results[0]!.state).toBe(InstanceCapacityState.Healthy);
  });
});

describe("the job's schedule", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("runs every five minutes, under the instance-health lease", async () => {
    expect(RunCron).toHaveBeenCalledWith(
      "InstanceHealth:EvaluateInstanceCapacity",
      {
        schedule: EVERY_FIVE_MINUTE,
        runOnStartup: false,
        timeoutInMS: OneUptimeDate.convertMinutesToMilliseconds(
          InstanceHealthLock.INSTANCE_HEALTH_JOB_TIMEOUT_IN_MINUTES,
        ),
      },
      expect.any(Function),
    );

    const leaseSpy: jest.SpyInstance = jest
      .spyOn(InstanceHealthLock, "runWithInstanceHealthLease")
      .mockResolvedValue(undefined as never);

    await runEvaluateInstanceCapacityWithLock();

    expect(leaseSpy).toHaveBeenCalledWith({
      jobName: INSTANCE_CAPACITY_JOB_NAME,
      lockLabel: "oneuptime:instance-health:instance-capacity",
      leaseTtlInSeconds:
        InstanceHealthLock.INSTANCE_HEALTH_LEASE_TTL_IN_SECONDS,
      run: expect.any(Function),
    });
  });

  /*
   * #12927: OneUptime Health says when the capacity check has not run for
   * 15 minutes, from the run each evaluation records once it is done.
   */
  test("records each evaluation once it is done, and never one that failed", async () => {
    const leaseSpy: jest.SpyInstance = jest
      .spyOn(InstanceHealthLock, "runWithInstanceHealthLease")
      .mockResolvedValue(undefined as never);
    const recordSpy: jest.SpyInstance = jest
      .spyOn(OwnCheckRuns, "record")
      .mockResolvedValue(undefined);

    await runEvaluateInstanceCapacityWithLock();

    const run: () => Promise<void> = (
      leaseSpy.mock.calls[0][0] as { run: () => Promise<void> }
    ).run;

    readFactsMock.mockResolvedValue(healthyFacts());
    useLatestLogs();

    await run();

    expect(recordSpy).toHaveBeenCalledTimes(1);
    expect(recordSpy).toHaveBeenCalledWith(OwnCheck.InstanceCapacity);

    recordSpy.mockClear();
    readFactsMock.mockRejectedValue(new Error("ClickHouse did not answer"));

    await expect(run()).rejects.toThrow("ClickHouse did not answer");
    expect(recordSpy).not.toHaveBeenCalled();

    readFactsMock.mockReset();
  });

  test("is a core job on every edition, with nothing to turn on", () => {
    expect(ENTERPRISE_OWNED_JOB_NAMES).not.toContain(
      INSTANCE_CAPACITY_JOB_NAME,
    );

    for (const file of [
      "EvaluateInstanceCapacity.ts",
      "InstanceCapacityNotification.ts",
    ]) {
      const source: string = fs
        .readFileSync(
          nodePath.join(
            __dirname,
            "../../../../FeatureSet/Workers/Jobs/InstanceHealth",
            file,
          ),
          "utf8",
        )
        .replace(/\/\*[\s\S]*?\*\//g, "")
        .replace(/(^|[^:])\/\/[^\n]*/g, "$1");

      expect(source).not.toContain("EnterpriseEdition");
      expect(source).not.toContain("IsBillingEnabled");
      expect(source).not.toContain("GlobalConfig");
    }
  });

  test("is registered with the other worker jobs", () => {
    expect(
      fs.readFileSync(
        nodePath.join(__dirname, "../../../../FeatureSet/Workers/Index.ts"),
        "utf8",
      ),
    ).toContain('import "./Jobs/InstanceHealth/EvaluateInstanceCapacity";');
  });
});
