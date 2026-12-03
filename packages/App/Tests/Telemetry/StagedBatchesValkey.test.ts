/*
 * Syslog, Fluent, security events and Kubernetes cost batches staged out of
 * their jobs (#12279), on a real Valkey with a real BullMQ queue and worker:
 * however large the batch, its job's hash holds a key to it - a few hundred
 * bytes, where it held the batch itself - and once the worker has processed
 * the job the batch's body is gone, so Valkey holds nothing of the batch:
 * not its body, and not in the completed job BullMQ keeps.
 *
 * It needs Valkey: CI's test-setup.sh starts one and `npm test` exports its
 * settings from config.env. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16279:6379 valkey/valkey:9.1-alpine
 *   VALKEY_HOST=localhost VALKEY_PORT=16279 \
 *     npx jest Tests/Telemetry/StagedBatchesValkey.test.ts
 *
 * The queues have names of their own, removed afterwards; the bodies are
 * the ones this suite stores, each deleted by the worker that read it.
 */

const mockWorkers: Array<{ close: () => Promise<void> }> = [];
let mockBuildWorker: ((...args: Array<unknown>) => unknown) | null = null;

jest.mock("Common/Server/Infrastructure/Queue", () => {
  type QueueModule = {
    default: unknown;
    QueueName: Record<string, string>;
  };

  const actual: QueueModule = jest.requireActual(
    "Common/Server/Infrastructure/Queue",
  ) as QueueModule;

  const suffix: string = `${process.pid}-${Date.now()}`;

  for (const name of [
    "Telemetry",
    "MonitorIngest",
    "TelemetryMonitorEvaluation",
    "SessionReplay",
  ]) {
    actual.QueueName[name] = `StagedBatches${name}Test-${suffix}`;
  }

  return {
    __esModule: true,
    default: actual.default,
    QueueName: actual.QueueName,
  };
});

/*
 * ProcessTelemetry builds its workers as it is imported, before Valkey is
 * connected: none of those is built. The suite builds the one it runs, the
 * Telemetry queue's, with the handler ProcessTelemetry gives it.
 */
jest.mock("Common/Server/Infrastructure/QueueWorker", () => {
  type QueueWorkerModule = {
    default: { getWorker: (...args: Array<unknown>) => unknown };
  };

  const actual: QueueWorkerModule = jest.requireActual(
    "Common/Server/Infrastructure/QueueWorker",
  ) as QueueWorkerModule;

  const getWorker: (...args: Array<unknown>) => unknown =
    actual.default.getWorker.bind(actual.default);

  mockBuildWorker = (...args: Array<unknown>): unknown => {
    const worker: unknown = getWorker(...args);
    mockWorkers.push(worker as { close: () => Promise<void> });
    return worker;
  };

  actual.default.getWorker = (): unknown => {
    return {};
  };

  return actual;
});

jest.mock("Common/Server/Utils/Telemetry/TelemetryIngestShedding", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/Telemetry/TelemetryIngestShedding",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    ...actual,
    default: {
      getRefusal: (): null => {
        return null;
      },
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      trace: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn(),
  };
});

jest.mock("../../FeatureSet/Telemetry/Services/SyslogIngestService", () => {
  return {
    __esModule: true,
    default: { processSyslogFromQueue: jest.fn() },
  };
});

jest.mock("../../FeatureSet/Telemetry/Services/FluentLogsIngestService", () => {
  return {
    __esModule: true,
    default: { processFluentLogsFromQueue: jest.fn() },
  };
});

jest.mock(
  "../../FeatureSet/Telemetry/Services/SecurityEventsIngestService",
  () => {
    return {
      __esModule: true,
      default: { processSecurityEventsFromQueue: jest.fn() },
    };
  },
);

jest.mock(
  "../../FeatureSet/Telemetry/Services/KubernetesCostIngestService",
  () => {
    return {
      __esModule: true,
      default: { processFromQueue: jest.fn() },
    };
  },
);

jest.mock(
  "isolated-vm",
  () => {
    return {
      __esModule: true,
      default: {},
      Isolate: jest.fn(),
      Reference: jest.fn(),
      Callback: jest.fn(),
      ExternalCopy: jest.fn(),
    };
  },
  { virtual: true },
);

import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";
import QueueWorker from "Common/Server/Infrastructure/QueueWorker";
import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import TelemetryIngestAttribution from "Common/Server/Utils/Telemetry/TelemetryIngestAttribution";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { createTelemetryJobHandler } from "../../FeatureSet/Telemetry/Jobs/TelemetryIngest/ProcessTelemetry";
import FluentLogsIngestService from "../../FeatureSet/Telemetry/Services/FluentLogsIngestService";
import KubernetesCostIngestService from "../../FeatureSet/Telemetry/Services/KubernetesCostIngestService";
import TelemetryQueueService, {
  KubernetesCostIngestJobData,
  TelemetryType,
} from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import SecurityEventsIngestService from "../../FeatureSet/Telemetry/Services/SecurityEventsIngestService";
import SyslogIngestService from "../../FeatureSet/Telemetry/Services/SyslogIngestService";

type BullQueue = ReturnType<typeof Queue.getQueue>;
type BullJob = Awaited<ReturnType<BullQueue["getJob"]>>;

const MIB: number = 1024 * 1024;
const PROJECT_ID: ObjectID = ObjectID.generate();

let queue: BullQueue;
let client: ClientType;

jest.setTimeout(120_000);

// A batch of about `bytes` of log lines that do not all repeat.
const lines: (bytes: number) => Array<string> = (
  bytes: number,
): Array<string> => {
  const result: Array<string> = [];
  let size: number = 0;

  for (let i: number = 0; size < bytes; i++) {
    const line: string = `<134>1 2026-12-03T10:00:00.${String(i % 1000).padStart(3, "0")}Z gw-${i % 17} app ${i} - - GET /api/v1/items/${(i * 7919) % 100_003} 200 ${(i * 31) % 997}ms`;
    result.push(line);
    size += line.length + 3;
  }

  return result;
};

const many: Array<string> = lines(5 * MIB);

const BATCHES: Array<{ type: TelemetryType; batch: JSONObject }> = [
  { type: TelemetryType.Syslog, batch: { messages: many } },
  {
    type: TelemetryType.FluentLogs,
    batch: {
      entries: many.map((log: string) => {
        return { log: log, stream: "stdout" };
      }),
    },
  },
  {
    type: TelemetryType.SecurityEvents,
    batch: {
      events: many.map((message: string) => {
        return { message: message, severity: 3 };
      }),
    },
  },
];

const COST_REPORT: JSONObject = {
  clusterName: "prod-eu",
  allocations: Array.from({ length: 5000 }, (_value: unknown, i: number) => {
    return {
      namespace: `team-${i % 40}`,
      workloadKind: "Deployment",
      workloadName: `api-${i}`,
      cpuCost: (i % 97) / 1000,
      ramCost: (i % 89) / 1000,
      totalCost: ((i % 97) + (i % 89)) / 1000,
    };
  }),
};

// A job's hash as Valkey holds it: its fields and values, in bytes.
const hashBytes: (jobId: string) => Promise<number> = async (
  jobId: string,
): Promise<number> => {
  const hash: Record<string, string> = await client.hgetall(
    `bull:${QueueName.Telemetry}:${jobId}`,
  );

  expect(Object.keys(hash).length).toBeGreaterThan(0);

  return Object.entries(hash).reduce(
    (total: number, [field, value]: [string, string]) => {
      return (
        total + Buffer.byteLength(field, "utf8") + Buffer.byteLength(value)
      );
    },
    0,
  );
};

const waitFor: (
  what: string,
  isDone: () => Promise<boolean>,
) => Promise<void> = async (
  what: string,
  isDone: () => Promise<boolean>,
): Promise<void> => {
  const deadline: number = Date.now() + 60_000;

  while (!(await isDone())) {
    if (Date.now() > deadline) {
      throw new Error(`Timed out waiting for ${what}`);
    }

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 50);
    });
  }
};

let queuedJobs: Array<NonNullable<BullJob>> = [];

beforeAll(async () => {
  await Redis.connect();
  client = Redis.getClient()!;
  queue = Queue.getQueue(QueueName.Telemetry);
  await queue.waitUntilReady();
  await queue.obliterate({ force: true });

  // Built now, run once the batches are queued (startProcessingJobs).
  mockBuildWorker!(
    QueueName.Telemetry,
    createTelemetryJobHandler(QueueName.Telemetry),
    { concurrency: 4 },
  );

  // No project here needs its batches attributed (that reads Postgres).
  jest
    .spyOn(TelemetryIngestAttribution, "isNeededFor")
    .mockResolvedValue(false);

  for (const { type, batch } of BATCHES) {
    await TelemetryQueueService.addTelemetryIngestJob(
      {
        projectId: PROJECT_ID,
        headers: { "content-type": "application/json" },
        body: batch,
        // As a gate that counted nothing leaves it.
        telemetryIngestionBudgetCharge: null,
      } as unknown as TelemetryRequest,
      type,
    );
  }

  await TelemetryQueueService.addKubernetesCostIngestJob({
    projectId: PROJECT_ID,
    costPayload: COST_REPORT,
  });

  queuedJobs = (await queue.getWaiting()) as Array<NonNullable<BullJob>>;
});

afterAll(async () => {
  for (const worker of mockWorkers) {
    await worker.close();
  }

  if (queue) {
    await queue.obliterate({ force: true });
    await queue.close();
  }

  jest.restoreAllMocks();
  await Redis.disconnect();
});

describe("a staged batch on a real queue", () => {
  test("every batch is queued, as its staged type, under the id of its kind", () => {
    expect(
      queuedJobs
        .map((job: NonNullable<BullJob>) => {
          return [
            String(job.id).split(`-${PROJECT_ID.toString()}-`)[0],
            job.data["type"],
          ];
        })
        .sort(),
    ).toEqual(
      [
        ["fluentlogs", TelemetryType.FluentLogsStaged],
        ["kubernetes-cost", TelemetryType.KubernetesCostIngestStaged],
        ["security-events", TelemetryType.SecurityEventsStaged],
        ["syslog", TelemetryType.SyslogStaged],
      ].sort(),
    );
  });

  test("each job's hash is under 2 KiB, however large its batch", async () => {
    for (const job of queuedJobs) {
      const stagedBodyBytes: number = job.data["stagedBodyBytes"] as number;

      expect(stagedBodyBytes).toBeGreaterThan(MIB / 2);
      expect(await hashBytes(String(job.id))).toBeLessThan(2048);
      expect(
        Number(
          await client.call(
            "MEMORY",
            "USAGE",
            `bull:${QueueName.Telemetry}:${String(job.id)}`,
          ),
        ),
      ).toBeLessThan(2048);
    }
  });

  test("each batch's body is stored beside its job, coded, with a time to live", async () => {
    for (const job of queuedJobs) {
      const bodyKey: string = job.data["bodyKey"] as string;
      const storedBytes: number = await client.strlen(bodyKey);

      expect(bodyKey.startsWith("telemetry:body:")).toBe(true);
      expect(storedBytes).toBeGreaterThan(0);
      expect(storedBytes).toBeLessThan(
        (job.data["stagedBodyBytes"] as number) / 4,
      );
      expect(await client.ttl(bodyKey)).toBeGreaterThan(0);
    }
  });

  test("the worker processes each as it was sent, and nothing of the batch is left in Valkey", async () => {
    QueueWorker.startProcessingJobs();

    await waitFor("every job to complete", async () => {
      return (await queue.getCompletedCount()) === queuedJobs.length;
    });

    expect(await queue.getFailedCount()).toBe(0);

    const handed: (process: unknown) => unknown = (
      process: unknown,
    ): unknown => {
      const mock: jest.Mock = process as jest.Mock;
      expect(mock).toHaveBeenCalledTimes(1);
      return (mock.mock.calls[0]![0] as TelemetryRequest).body;
    };

    expect(handed(SyslogIngestService.processSyslogFromQueue)).toStrictEqual(
      BATCHES[0]!.batch,
    );
    expect(
      handed(FluentLogsIngestService.processFluentLogsFromQueue),
    ).toStrictEqual(BATCHES[1]!.batch);
    expect(
      handed(SecurityEventsIngestService.processSecurityEventsFromQueue),
    ).toStrictEqual(BATCHES[2]!.batch);

    const cost: jest.Mock =
      KubernetesCostIngestService.processFromQueue as unknown as jest.Mock;
    expect(cost).toHaveBeenCalledTimes(1);
    expect(
      (cost.mock.calls[0]![0] as KubernetesCostIngestJobData).costPayload,
    ).toStrictEqual(COST_REPORT);

    // Deleted once processed: the DEL is sent as the job completes.
    await waitFor("every body to be deleted", async () => {
      for (const job of queuedJobs) {
        if ((await client.exists(job.data["bodyKey"] as string)) !== 0) {
          return false;
        }
      }

      return true;
    });

    // The completed jobs BullMQ keeps hold a key, not a batch.
    for (const job of queuedJobs) {
      expect(await hashBytes(String(job.id))).toBeLessThan(2048);
    }
  });
});
