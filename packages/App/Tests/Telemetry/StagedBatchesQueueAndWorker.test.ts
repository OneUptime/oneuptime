import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * Syslog, Fluent, security events and Kubernetes cost batches staged out of
 * their BullMQ jobs (#12279), from the queue to the worker. Their jobs carry
 * a key, not the batch: serialized as the job's data was, zstd-coded and
 * stored as an OTLP body is, read back under the worker's decode byte
 * budget, deleted once the job succeeds. The worker hands its service
 * exactly what it handed it when the batch rode in the job - and still
 * processes the jobs a release before this one queued that way.
 *
 * The queue and the body store are in memory: the job's data is kept as
 * Redis keeps it (JSON), the body as Valkey keeps it (bytes).
 */

interface MockQueuedJob {
  queueName: string;
  id: string;
  name: string;
  data: Record<string, unknown>;
  // The job's data as BullMQ writes it into the job's hash.
  dataBytes: number;
}

const mockQueuedJobs: Array<MockQueuedJob> = [];
const mockBodies: Map<string, Buffer> = new Map<string, Buffer>();

jest.mock("Common/Server/Infrastructure/QueueWorker", () => {
  return {
    __esModule: true,
    default: { getWorker: jest.fn() },
  };
});

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: {
      addJob: jest.fn(
        async (
          queueName: string,
          jobId: string,
          name: string,
          data: Record<string, unknown>,
        ): Promise<void> => {
          const json: string = JSON.stringify(data);

          mockQueuedJobs.push({
            queueName: queueName,
            id: jobId,
            name: name,
            data: JSON.parse(json) as Record<string, unknown>,
            dataBytes: Buffer.byteLength(json, "utf8"),
          });
        },
      ),
    },
    QueueName: {
      Workflow: "Workflow",
      Worker: "Worker",
      Telemetry: "Telemetry",
      MonitorIngest: "MonitorIngest",
      TelemetryMonitorEvaluation: "TelemetryMonitorEvaluation",
      SessionReplay: "SessionReplay",
      Runbook: "Runbook",
      MarketingEvent: "MarketingEvent",
    },
  };
});

jest.mock("../../FeatureSet/Telemetry/Utils/TelemetryBodyStore", () => {
  let keyCounter: number = 0;

  return {
    __esModule: true,
    default: {
      storeBody: jest.fn(async (buffer: Buffer): Promise<string> => {
        keyCounter++;
        const key: string = `telemetry:body:staged-${keyCounter}`;
        // A copy: Valkey keeps the bytes, not the caller's buffer.
        mockBodies.set(key, Buffer.from(buffer));
        return key;
      }),
      readBody: jest.fn(async (key: string): Promise<Buffer | null> => {
        return mockBodies.get(key) ?? null;
      }),
      deleteBody: jest.fn(async (key: string): Promise<void> => {
        mockBodies.delete(key);
      }),
      refreshTtl: jest.fn(),
    },
  };
});

const mockGetRefusal: jest.Mock = jest.fn() as unknown as jest.Mock;

jest.mock("Common/Server/Utils/Telemetry/TelemetryIngestShedding", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/Telemetry/TelemetryIngestShedding",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    ...actual,
    default: { getRefusal: mockGetRefusal },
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

import Queue, { QueueJob, QueueName } from "Common/Server/Infrastructure/Queue";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import {
  parseQueuedTelemetryJobId,
  TelemetryIngestShedError,
} from "Common/Server/Utils/Telemetry/TelemetryIngestShedding";
import TelemetryIngestAttribution from "Common/Server/Utils/Telemetry/TelemetryIngestAttribution";
import TelemetryIngestLoss, {
  TelemetryIngestLossReason,
} from "Common/Server/Utils/Telemetry/TelemetryIngestLoss";
import { JSONObject } from "Common/Types/JSON";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
import {
  TelemetryIngestionBudgetRefusal,
  TelemetryIngestionBudgetRefusalKind,
  TelemetryIngestionBudgetScope,
} from "Common/Types/Telemetry/TelemetryIngestionBudget";
import {
  createTelemetryJobHandler,
  describeUnknownTelemetryJob,
  setTelemetryDecodeByteBudgetForTesting,
} from "../../FeatureSet/Telemetry/Jobs/TelemetryIngest/ProcessTelemetry";
import FluentLogsIngestService from "../../FeatureSet/Telemetry/Services/FluentLogsIngestService";
import KubernetesCostIngestService from "../../FeatureSet/Telemetry/Services/KubernetesCostIngestService";
import TelemetryQueueService, {
  KubernetesCostIngestJobData,
  TelemetryType,
} from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import SecurityEventsIngestService from "../../FeatureSet/Telemetry/Services/SecurityEventsIngestService";
import SyslogIngestService from "../../FeatureSet/Telemetry/Services/SyslogIngestService";
import OtelPayloadDecoder from "../../FeatureSet/Telemetry/Utils/OtelPayloadDecoder";
import TelemetryBodyStore from "../../FeatureSet/Telemetry/Utils/TelemetryBodyStore";
import defaultDecodeByteBudget, {
  TelemetryDecodeByteBudget,
} from "../../FeatureSet/Telemetry/Utils/TelemetryDecodeByteBudget";

const MIB: number = 1024 * 1024;
const PROJECT_ID: string = "4b8b3c5e-2f4a-4d6e-9a1b-7c3d5e7f9a1b";

type Handler = (job: QueueJob, token?: string) => Promise<void>;

const handler: Handler = createTelemetryJobHandler(QueueName.Telemetry);

const processSyslog: jest.Mock =
  SyslogIngestService.processSyslogFromQueue as unknown as jest.Mock;
const processFluent: jest.Mock =
  FluentLogsIngestService.processFluentLogsFromQueue as unknown as jest.Mock;
const processSecurity: jest.Mock =
  SecurityEventsIngestService.processSecurityEventsFromQueue as unknown as jest.Mock;
const processCost: jest.Mock =
  KubernetesCostIngestService.processFromQueue as unknown as jest.Mock;

// Each kind of batch, as its handler shapes it, and the service it reaches.
interface Kind {
  name: string;
  type: TelemetryType;
  stagedType: TelemetryType;
  signal: string;
  batch: () => JSONObject;
  process: jest.Mock;
}

const KINDS: Array<Kind> = [
  {
    name: "syslog",
    type: TelemetryType.Syslog,
    stagedType: TelemetryType.SyslogStaged,
    signal: ProductType.Logs,
    batch: (): JSONObject => {
      return {
        messages: [
          "<134>1 2026-12-03T10:00:00.003Z gw sshd 4121 - - Accepted key",
          "<13>Dec  3 10:00:01 gw kernel: über ✓ 日本語 🚀",
        ],
      };
    },
    process: processSyslog,
  },
  {
    name: "Fluent",
    type: TelemetryType.FluentLogs,
    stagedType: TelemetryType.FluentLogsStaged,
    signal: ProductType.Logs,
    batch: (): JSONObject => {
      return {
        entries: [
          { log: "GET /health 200", stream: "stdout", kubernetes: { a: 1 } },
          { message: "x\u2028y", level: "warn", n: [0.1, -0, 1e21] },
        ],
      };
    },
    process: processFluent,
  },
  {
    name: "security events",
    type: TelemetryType.SecurityEvents,
    stagedType: TelemetryType.SecurityEventsStaged,
    signal: ProductType.SecurityEvents,
    batch: (): JSONObject => {
      return {
        events: [{ alert: { signature: "ET SCAN", severity: 2 } }],
        format: "crowdsec",
        connectionId: "6f7b2a8e-1b2c-4d5e-8f90-1234567890ab",
      };
    },
    process: processSecurity,
  },
];

const COST_REPORT: () => JSONObject = (): JSONObject => {
  return {
    clusterName: "prod-eu",
    windowStart: "2026-12-03T09:00:00Z",
    windowEnd: "2026-12-03T10:00:00Z",
    allocations: [
      {
        namespace: "checkout",
        workloadKind: "Deployment",
        workloadName: "api",
        cpuCost: 0.125,
        ramCost: 0.0625,
        totalCost: 0.1875,
      },
    ],
  };
};

const HEADERS: Record<string, string> = {
  "content-type": "application/json",
  "x-oneuptime-token": "never-queued",
  "x-oneuptime-service-name": "gateway",
};

const request: (body: unknown) => TelemetryRequest = (
  body: unknown,
): TelemetryRequest => {
  return {
    projectId: new ObjectID(PROJECT_ID),
    headers: { ...HEADERS },
    body: body,
    // As a gate that counted nothing leaves it: no budget is in force.
    telemetryIngestionBudgetCharge: null,
  } as unknown as TelemetryRequest;
};

const lastQueuedJob: () => MockQueuedJob = (): MockQueuedJob => {
  expect(mockQueuedJobs.length).toBeGreaterThan(0);
  return mockQueuedJobs[mockQueuedJobs.length - 1]!;
};

// A worker's turn at a queued job.
const work: (
  queued: MockQueuedJob | Record<string, unknown>,
  attemptsMade?: number,
) => Promise<void> = async (
  queued: MockQueuedJob | Record<string, unknown>,
  attemptsMade: number = 0,
): Promise<void> => {
  const data: Record<string, unknown> =
    "dataBytes" in queued
      ? (queued as MockQueuedJob).data
      : (queued as Record<string, unknown>);

  await handler({
    id: "dataBytes" in queued ? (queued as MockQueuedJob).id : "legacy-job",
    name: "ProcessTelemetry",
    data: data,
    attemptsMade: attemptsMade,
    opts: { attempts: 3 },
    timestamp: Date.now(),
  } as unknown as QueueJob);
};

/*
 * A job as a release before this one queued it: the batch in its data, as
 * Redis returned it.
 */
const legacyJob: (data: {
  type: TelemetryType;
  batch: JSONObject;
}) => Record<string, unknown> = (data: {
  type: TelemetryType;
  batch: JSONObject;
}): Record<string, unknown> => {
  const job: Record<string, unknown> =
    data.type === TelemetryType.KubernetesCostIngest
      ? {
          type: data.type,
          projectId: PROJECT_ID,
          ingestionTimestamp: new Date("2026-12-03T10:00:00Z"),
          kubernetesCostIngest: {
            projectId: PROJECT_ID,
            costPayload: data.batch,
            ingestionTimestamp: new Date("2026-12-03T10:00:00Z"),
          },
        }
      : {
          type: data.type,
          projectId: PROJECT_ID,
          requestHeaders: { "content-type": "application/json" },
          ingestionTimestamp: new Date("2026-12-03T10:00:00Z"),
          requestBody: data.batch,
        };

  return JSON.parse(JSON.stringify(job)) as Record<string, unknown>;
};

// What a service was handed: the request a worker case builds.
const handedRequest: (process: jest.Mock, call?: number) => TelemetryRequest = (
  process: jest.Mock,
  call: number = 0,
): TelemetryRequest => {
  return process.mock.calls[call]![0] as TelemetryRequest;
};

const shed: TelemetryIngestionBudgetRefusal = {
  kind: TelemetryIngestionBudgetRefusalKind.QueueBacklogged,
  scope: TelemetryIngestionBudgetScope.Project,
  signal: ProductType.Logs,
  message: "refused for a test",
  retryAfterSeconds: 30,
  resetsAt: new Date("2026-12-03T22:00:30Z"),
};

beforeEach(() => {
  mockQueuedJobs.length = 0;
  mockBodies.clear();
  jest.clearAllMocks();
  mockGetRefusal.mockReturnValue(null);
  processSyslog.mockReset().mockResolvedValue(undefined as never);
  processFluent.mockReset().mockResolvedValue(undefined as never);
  processSecurity.mockReset().mockResolvedValue(undefined as never);
  processCost.mockReset().mockResolvedValue(undefined as never);
  jest
    .spyOn(TelemetryIngestAttribution, "isNeededFor")
    .mockResolvedValue(false as never);
});

afterEach(() => {
  setTelemetryDecodeByteBudgetForTesting(defaultDecodeByteBudget);
  jest.restoreAllMocks();
});

describe("a batch is queued with its body staged, not in its job", () => {
  test.each(KINDS)(
    "a $name batch: its job carries the key of its body and its size",
    async (kind: Kind) => {
      const batch: JSONObject = kind.batch();

      await TelemetryQueueService.addTelemetryIngestJob(
        request(batch),
        kind.type,
      );

      const queued: MockQueuedJob = lastQueuedJob();
      const json: string = JSON.stringify(batch);

      expect(queued.queueName).toBe("Telemetry");
      expect(queued.name).toBe("ProcessTelemetry");
      expect(queued.data["type"]).toBe(kind.stagedType);
      expect(queued.data["bodyFormat"]).toBe("json");
      expect(queued.data["bodyEncoding"]).toBe("zstd");
      expect(queued.data["stagedBodyBytes"]).toBe(
        Buffer.byteLength(json, "utf8"),
      );
      expect(Object.keys(queued.data)).not.toContain("requestBody");

      // The body is the batch's JSON, as the job's data held it.
      const stored: Buffer = mockBodies.get(queued.data["bodyKey"] as string)!;
      expect(stored).toBeDefined();
      expect(
        (await OtelPayloadDecoder.decompress(stored, "zstd")).toString("utf-8"),
      ).toBe(json);

      // Headers are whitelisted as before: never the ingestion token.
      expect(queued.data["requestHeaders"]).toEqual({
        "x-oneuptime-service-name": "gateway",
      });
    },
  );

  test.each(KINDS)(
    "a $name job is named for its kind, so every release's sampler counts it",
    async (kind: Kind) => {
      await TelemetryQueueService.addTelemetryIngestJob(
        request(kind.batch()),
        kind.type,
      );

      const queued: MockQueuedJob = lastQueuedJob();

      expect(queued.id.startsWith(`${kind.type}-${PROJECT_ID}-`)).toBe(true);
      expect(parseQueuedTelemetryJobId(queued.id)).toEqual({
        projectId: PROJECT_ID,
        signal: kind.signal,
      });
    },
  );

  test.each(KINDS)(
    "a 5 MiB $name batch leaves its job's hash a few hundred bytes",
    async (kind: Kind) => {
      const line: string = "2026-12-03T10:00:00Z gw app[12]: ".padEnd(200, "x");
      const many: Array<string> = Array.from(
        { length: Math.ceil((5 * MIB) / 200) },
        (_value: unknown, i: number) => {
          return `${line} ${i}`;
        },
      );
      const batch: JSONObject =
        kind.type === TelemetryType.Syslog
          ? { messages: many }
          : kind.type === TelemetryType.FluentLogs
            ? {
                entries: many.map((log: string) => {
                  return { log };
                }),
              }
            : {
                events: many.map((message: string) => {
                  return { message };
                }),
              };

      await TelemetryQueueService.addTelemetryIngestJob(
        request(batch),
        kind.type,
      );

      const queued: MockQueuedJob = lastQueuedJob();

      expect(queued.data["stagedBodyBytes"]).toBeGreaterThan(5 * MIB);
      // The issue's ceiling for the whole hash is 2 KiB.
      expect(queued.dataBytes).toBeLessThan(1024);
      // Stored coded: a fraction of its JSON.
      expect(
        mockBodies.get(queued.data["bodyKey"] as string)!.length,
      ).toBeLessThan((queued.data["stagedBodyBytes"] as number) / 4);
    },
  );

  test("a Kubernetes cost report: its job carries the key of its report, not the report", async () => {
    const report: JSONObject = COST_REPORT();

    await TelemetryQueueService.addKubernetesCostIngestJob({
      projectId: new ObjectID(PROJECT_ID),
      costPayload: report,
    });

    const queued: MockQueuedJob = lastQueuedJob();
    const json: string = JSON.stringify(report);

    expect(queued.queueName).toBe("Telemetry");
    expect(queued.data["type"]).toBe(TelemetryType.KubernetesCostIngestStaged);
    expect(queued.data["bodyFormat"]).toBe("json");
    expect(queued.data["bodyEncoding"]).toBe("zstd");
    expect(queued.data["stagedBodyBytes"]).toBe(Buffer.byteLength(json));

    const costJob: KubernetesCostIngestJobData = queued.data[
      "kubernetesCostIngest"
    ] as unknown as KubernetesCostIngestJobData;

    expect(Object.keys(costJob).sort()).toEqual([
      "ingestionTimestamp",
      "projectId",
    ]);
    expect(costJob.projectId).toBe(PROJECT_ID);

    expect(
      (
        await OtelPayloadDecoder.decompress(
          mockBodies.get(queued.data["bodyKey"] as string)!,
          "zstd",
        )
      ).toString("utf-8"),
    ).toBe(json);

    expect(queued.id.startsWith(`kubernetes-cost-${PROJECT_ID}-`)).toBe(true);
    expect(parseQueuedTelemetryJobId(queued.id)).toEqual({
      projectId: PROJECT_ID,
      signal: "kubernetes-cost",
    });
  });

  test("a 5,000-row cost report leaves its job's hash a few hundred bytes", async () => {
    const report: JSONObject = COST_REPORT();
    const row: JSONObject = (report["allocations"] as Array<JSONObject>)[0]!;

    report["allocations"] = Array.from(
      { length: 5000 },
      (_value: unknown, i: number) => {
        return { ...row, workloadName: `api-${i}` };
      },
    );

    await TelemetryQueueService.addKubernetesCostIngestJob({
      projectId: new ObjectID(PROJECT_ID),
      costPayload: report,
    });

    const queued: MockQueuedJob = lastQueuedJob();

    expect(queued.data["stagedBodyBytes"]).toBeGreaterThan(500_000);
    expect(queued.dataBytes).toBeLessThan(1024);
  });

  test.each(KINDS)(
    "a $name batch its queue refuses leaves no body behind",
    async (kind: Kind) => {
      (Queue.addJob as unknown as jest.Mock).mockRejectedValueOnce(
        new Error("queue down") as never,
      );

      await expect(
        TelemetryQueueService.addTelemetryIngestJob(
          request(kind.batch()),
          kind.type,
        ),
      ).rejects.toThrow("queue down");

      expect(TelemetryBodyStore.storeBody).toHaveBeenCalledTimes(1);
      expect(mockBodies.size).toBe(0);
    },
  );

  test("a cost report its queue refuses leaves no body behind", async () => {
    (Queue.addJob as unknown as jest.Mock).mockRejectedValueOnce(
      new Error("queue down") as never,
    );

    await expect(
      TelemetryQueueService.addKubernetesCostIngestJob({
        projectId: new ObjectID(PROJECT_ID),
        costPayload: COST_REPORT(),
      }),
    ).rejects.toThrow("queue down");

    expect(TelemetryBodyStore.storeBody).toHaveBeenCalledTimes(1);
    expect(mockBodies.size).toBe(0);
  });

  test.each(KINDS)(
    "a $name batch a Valkey cannot store is refused, as one it could not queue was",
    async (kind: Kind) => {
      (
        TelemetryBodyStore.storeBody as unknown as jest.Mock
      ).mockRejectedValueOnce(
        new Error("Redis not connected; cannot store telemetry body") as never,
      );

      await expect(
        TelemetryQueueService.addTelemetryIngestJob(
          request(kind.batch()),
          kind.type,
        ),
      ).rejects.toThrow("Redis not connected");

      expect(mockQueuedJobs).toHaveLength(0);
    },
  );

  test.each(KINDS)(
    "a $name batch of a flooding project is refused before anything is stored",
    async (kind: Kind) => {
      mockGetRefusal.mockReturnValue(shed);

      await expect(
        TelemetryQueueService.addTelemetryIngestJob(
          request(kind.batch()),
          kind.type,
        ),
      ).rejects.toBeInstanceOf(TelemetryIngestShedError);

      expect(TelemetryBodyStore.storeBody).not.toHaveBeenCalled();
      expect(mockQueuedJobs).toHaveLength(0);
    },
  );

  test("a cost report of a flooding project is refused before anything is stored", async () => {
    mockGetRefusal.mockReturnValue(shed);

    await expect(
      TelemetryQueueService.addKubernetesCostIngestJob({
        projectId: new ObjectID(PROJECT_ID),
        costPayload: COST_REPORT(),
      }),
    ).rejects.toBeInstanceOf(TelemetryIngestShedError);

    expect(TelemetryBodyStore.storeBody).not.toHaveBeenCalled();
    expect(mockQueuedJobs).toHaveLength(0);
  });
});

describe("the worker processes a staged batch as it processed one in its job", () => {
  test.each(KINDS)(
    "a $name batch reaches its service as it did from the job's data",
    async (kind: Kind) => {
      const batch: JSONObject = kind.batch();

      // As a release before this one queued it.
      await work(legacyJob({ type: kind.type, batch }));

      // As this one does.
      await TelemetryQueueService.addTelemetryIngestJob(
        request(batch),
        kind.type,
      );
      await work(lastQueuedJob());

      expect(kind.process).toHaveBeenCalledTimes(2);

      const before: TelemetryRequest = handedRequest(kind.process, 0);
      const now: TelemetryRequest = handedRequest(kind.process, 1);

      expect(now.body).toStrictEqual(before.body);
      expect(JSON.stringify(now.body)).toBe(JSON.stringify(batch));
      expect(now.projectId.toString()).toBe(before.projectId.toString());
      expect(now.headers).toEqual({
        "x-oneuptime-service-name": "gateway",
      });
      expect(now.telemetryIngestAttribution ?? null).toBe(
        before.telemetryIngestAttribution ?? null,
      );
    },
  );

  test("a cost report reaches its service as it did from the job's data", async () => {
    const report: JSONObject = COST_REPORT();

    await work(
      legacyJob({ type: TelemetryType.KubernetesCostIngest, batch: report }),
    );

    await TelemetryQueueService.addKubernetesCostIngestJob({
      projectId: new ObjectID(PROJECT_ID),
      costPayload: report,
    });
    await work(lastQueuedJob());

    expect(processCost).toHaveBeenCalledTimes(2);

    const before: KubernetesCostIngestJobData = processCost.mock
      .calls[0]![0] as KubernetesCostIngestJobData;
    const now: KubernetesCostIngestJobData = processCost.mock
      .calls[1]![0] as KubernetesCostIngestJobData;

    expect(now.costPayload).toStrictEqual(before.costPayload);
    expect(now.costPayload).toStrictEqual(report);
    expect(now.projectId).toBe(PROJECT_ID);
    expect(typeof now.ingestionTimestamp).toBe(
      typeof before.ingestionTimestamp,
    );
  });

  test.each(KINDS)(
    "a $name batch's body is deleted once its job succeeds, and only then",
    async (kind: Kind) => {
      await TelemetryQueueService.addTelemetryIngestJob(
        request(kind.batch()),
        kind.type,
      );

      const queued: MockQueuedJob = lastQueuedJob();
      const bodyKey: string = queued.data["bodyKey"] as string;

      // A first attempt that fails keeps it for the retry...
      kind.process.mockRejectedValueOnce(new Error("ClickHouse down") as never);
      await expect(work(queued, 0)).rejects.toThrow("ClickHouse down");
      expect(mockBodies.has(bodyKey)).toBe(true);

      // ...which reads the same batch again, and deletes it on success.
      await work(queued, 1);
      expect(kind.process).toHaveBeenCalledTimes(2);
      expect(handedRequest(kind.process, 1).body).toStrictEqual(
        handedRequest(kind.process, 0).body,
      );
      expect(mockBodies.has(bodyKey)).toBe(false);
    },
  );

  test("a cost report's body is deleted once its job succeeds", async () => {
    await TelemetryQueueService.addKubernetesCostIngestJob({
      projectId: new ObjectID(PROJECT_ID),
      costPayload: COST_REPORT(),
    });

    await work(lastQueuedJob());

    expect(processCost).toHaveBeenCalledTimes(1);
    expect(mockBodies.size).toBe(0);
  });

  test.each(KINDS)(
    "a $name batch whose last attempt fails has its body deleted, not left for its TTL",
    async (kind: Kind) => {
      await TelemetryQueueService.addTelemetryIngestJob(
        request(kind.batch()),
        kind.type,
      );

      kind.process.mockRejectedValueOnce(new Error("ClickHouse down") as never);
      await expect(work(lastQueuedJob(), 2)).rejects.toThrow("ClickHouse down");

      expect(mockBodies.size).toBe(0);
    },
  );

  test.each(KINDS)(
    "a $name batch whose body is gone is lost, recorded as lost, and not retried",
    async (kind: Kind) => {
      const recordLoss: jest.Mock = jest
        .spyOn(TelemetryIngestLoss, "record")
        .mockImplementation((() => {}) as never) as unknown as jest.Mock;

      await TelemetryQueueService.addTelemetryIngestJob(
        request(kind.batch()),
        kind.type,
      );

      // Its time to live ran out while it waited.
      mockBodies.clear();

      const failed: unknown = await work(lastQueuedJob()).then(
        () => {
          return null;
        },
        (error: unknown) => {
          return error;
        },
      );

      expect((failed as Error).name).toBe("UnrecoverableError");
      expect((failed as Error).message).toContain("was gone");
      expect(kind.process).not.toHaveBeenCalled();
      expect(recordLoss).toHaveBeenCalledTimes(1);
      expect((recordLoss.mock.calls[0]![0] as { reason: string }).reason).toBe(
        TelemetryIngestLossReason.BodyExpired,
      );
    },
  );

  test.each(KINDS)(
    "a $name batch's job of an earlier release has no body to delete",
    async (kind: Kind) => {
      await work(legacyJob({ type: kind.type, batch: kind.batch() }));

      expect(kind.process).toHaveBeenCalledTimes(1);
      expect(TelemetryBodyStore.readBody).not.toHaveBeenCalled();
      expect(TelemetryBodyStore.deleteBody).not.toHaveBeenCalled();
    },
  );

  test.each(
    KINDS.filter((kind: Kind) => {
      return kind.type !== TelemetryType.SecurityEvents;
    }),
  )(
    "a $name batch is shared out at the size it was staged at, as one in its job was",
    async (kind: Kind) => {
      (TelemetryIngestAttribution.isNeededFor as unknown as jest.Mock)
        .mockReset()
        .mockResolvedValue(true as never);
      const forBatch: jest.Mock = jest
        .spyOn(TelemetryIngestAttribution, "forBatch")
        .mockResolvedValue(null as never) as unknown as jest.Mock;

      const batch: JSONObject = kind.batch();

      await work(legacyJob({ type: kind.type, batch }));
      await TelemetryQueueService.addTelemetryIngestJob(
        request(batch),
        kind.type,
      );
      await work(lastQueuedJob());

      expect(forBatch).toHaveBeenCalledTimes(2);

      const before: { bytes: number; signal: string } = forBatch.mock
        .calls[0]![0] as { bytes: number; signal: string };
      const now: { bytes: number; signal: string } = forBatch.mock
        .calls[1]![0] as { bytes: number; signal: string };

      expect(now.bytes).toBe(before.bytes);
      expect(now.bytes).toBe(Buffer.byteLength(JSON.stringify(batch)));
      expect(now.signal).toBe(before.signal);
    },
  );
});

describe("a burst of large staged batches on one worker", () => {
  test("100 Fluent batches of 50 MiB each never hold more than the decode byte budget", async () => {
    const budget: TelemetryDecodeByteBudget = new TelemetryDecodeByteBudget(
      256 * MIB,
    );
    setTelemetryDecodeByteBudgetForTesting(budget);

    // Each batch is 50 MiB of JSON once read; none is made for the test.
    jest
      .spyOn(OtelPayloadDecoder, "decodeJsonFromQueue")
      .mockImplementation(async () => {
        return { body: { entries: [{ log: "x" }] }, decodedBytes: 50 * MIB };
      });

    let inService: number = 0;
    let peakInService: number = 0;
    let peakBytes: number = 0;

    processFluent.mockImplementation(async (): Promise<void> => {
      inService++;
      peakInService = Math.max(peakInService, inService);
      peakBytes = Math.max(peakBytes, budget.inFlightBytes);
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 2);
      });
      inService--;
    });

    const jobs: Array<Record<string, unknown>> = Array.from(
      { length: 100 },
      (_value: unknown, i: number) => {
        return {
          type: TelemetryType.FluentLogsStaged,
          projectId: PROJECT_ID,
          requestHeaders: {},
          bodyKey: `telemetry:body:burst-${i}`,
          bodyFormat: "json",
          bodyEncoding: "zstd",
          stagedBodyBytes: 50 * MIB,
        };
      },
    );

    await Promise.all(
      jobs.map((job: Record<string, unknown>) => {
        return work(job);
      }),
    );

    expect(processFluent).toHaveBeenCalledTimes(100);
    // Five of 50 MiB fit in 256 MiB; a sixth waits.
    expect(peakInService).toBe(5);
    expect(peakBytes).toBeLessThanOrEqual(256 * MIB);
    expect(peakBytes).toBe(250 * MIB);
    expect(budget.inFlightBytes).toBe(0);
    expect(budget.waitingCount).toBe(0);
  });

  test("a batch is held to its staged size before its body is read", async () => {
    const budget: TelemetryDecodeByteBudget = new TelemetryDecodeByteBudget(
      256 * MIB,
    );
    setTelemetryDecodeByteBudgetForTesting(budget);

    await TelemetryQueueService.addTelemetryIngestJob(
      request(KINDS[0]!.batch()),
      TelemetryType.Syslog,
    );
    const queued: MockQueuedJob = lastQueuedJob();

    let heldWhileReading: number = -1;

    (
      TelemetryBodyStore.readBody as unknown as jest.Mock
    ).mockImplementationOnce((async (key: string): Promise<Buffer | null> => {
      heldWhileReading = budget.inFlightBytes;
      return mockBodies.get(key) ?? null;
    }) as never);

    let heldWhileProcessing: number = -1;

    processSyslog.mockImplementationOnce((async (): Promise<void> => {
      heldWhileProcessing = budget.inFlightBytes;
    }) as never);

    await work(queued);

    expect(heldWhileReading).toBe(queued.data["stagedBodyBytes"]);
    expect(heldWhileProcessing).toBe(queued.data["stagedBodyBytes"]);
    expect(budget.inFlightBytes).toBe(0);
  });

  test("a batch whose service fails gives its bytes back", async () => {
    const budget: TelemetryDecodeByteBudget = new TelemetryDecodeByteBudget(
      64 * MIB,
    );
    setTelemetryDecodeByteBudgetForTesting(budget);

    await TelemetryQueueService.addTelemetryIngestJob(
      request(KINDS[2]!.batch()),
      TelemetryType.SecurityEvents,
    );

    processSecurity.mockRejectedValueOnce(
      new Error("ClickHouse down") as never,
    );

    await expect(work(lastQueuedJob())).rejects.toThrow("ClickHouse down");
    expect(budget.inFlightBytes).toBe(0);
    expect(budget.waitingCount).toBe(0);
  });
});

describe("a rolling upgrade", () => {
  // TelemetryType's values in the release before #12279.
  const EARLIER_RELEASE_TYPES: Array<string> = [
    "logs",
    "traces",
    "metrics",
    "profiles",
    "syslog",
    "fluentlogs",
    "security-events",
    "probe-ingest",
    "server-monitor-ingest",
    "incoming-request-ingest",
    "incoming-request-pending",
    "telemetry-monitor-evaluation",
    "kubernetes-cost-ingest",
    "session-replay",
    "product-analytics-events",
  ];

  const STAGED_TYPES: Array<TelemetryType> = [
    TelemetryType.SyslogStaged,
    TelemetryType.FluentLogsStaged,
    TelemetryType.SecurityEventsStaged,
    TelemetryType.KubernetesCostIngestStaged,
  ];

  test.each(STAGED_TYPES)(
    "a worker of the earlier release does not know %s, so hands its job back",
    (type: TelemetryType) => {
      expect(EARLIER_RELEASE_TYPES).not.toContain(type);
    },
  );

  test.each(STAGED_TYPES)(
    "this release processes %s",
    (type: TelemetryType) => {
      expect(describeUnknownTelemetryJob({ type } as never)).toBeNull();
    },
  );

  test("every type the earlier release queued is still processed", () => {
    for (const type of EARLIER_RELEASE_TYPES) {
      expect(describeUnknownTelemetryJob({ type } as never)).toBeNull();
    }
  });

  test("a job of a later release's type is still handed back", () => {
    expect(
      describeUnknownTelemetryJob({ type: "fluentlogs-v3" } as never),
    ).toBe('telemetry of type "fluentlogs-v3"');
  });
});
