import { beforeEach, describe, expect, test } from "@jest/globals";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";
import TelemetryQueueService, {
  TelemetryIngestJobData,
  TelemetryType,
  getQueueNameForTelemetryType,
  getTelemetryJobPriority,
  isBulkTelemetryType,
} from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import fs from "fs";
import path from "path";

/*
 * ISOLATED QUEUES FOR MONITORING, TELEMETRY EVALUATION, SESSION REPLAY,
 * AND BULK TELEMETRY (OneUptime issues #11131, #9237, #11744).
 *
 * Monitoring work previously shared the single Telemetry queue with bulk
 * OTLP traffic using a BullMQ priority ZSET (priority: 10). Dedicated
 * queues now isolate each workload natively with plain O(1) FIFO lists
 * (no priority ZSET overhead):
 *   - MonitorIngest: ProbeIngest (including probe-response-batch),
 *     ServerMonitorIngest, IncomingRequestIngest, IncomingRequestPending
 *   - TelemetryMonitorEvaluation: TelemetryMonitorEvaluation (#9237)
 *   - SessionReplay: SessionReplay (native BullMQ concurrency)
 *   - Telemetry: bulk OTLP/logs/traces/metrics/profiles/syslog/fluent/
 *     security/kubernetes-cost/product-analytics
 */

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: {
      addJob: jest.fn().mockResolvedValue(undefined),
    },
    QueueName: {
      Workflow: "Workflow",
      Worker: "Worker",
      Telemetry: "Telemetry",
      MonitorIngest: "MonitorIngest",
      TelemetryMonitorEvaluation: "TelemetryMonitorEvaluation",
      SessionReplay: "SessionReplay",
      Runbook: "Runbook",
    },
  };
});

jest.mock("../../FeatureSet/Telemetry/Utils/TelemetryBodyStore", () => {
  return {
    __esModule: true,
    default: {
      storeBody: jest.fn().mockResolvedValue("telemetry:body:test-key"),
      readBody: jest.fn(),
      deleteBody: jest.fn(),
    },
  };
});

jest.mock("../../FeatureSet/Telemetry/Utils/SessionReplayChunkStore", () => {
  return {
    __esModule: true,
    default: {
      storeBody: jest.fn().mockResolvedValue("session-replay:body:test-key"),
      readBody: jest.fn(),
      deleteBody: jest.fn(),
    },
  };
});

jest.mock(
  "../../FeatureSet/Telemetry/Utils/IncomingRequestPendingStore",
  () => {
    return {
      __esModule: true,
      default: {
        push: jest.fn().mockResolvedValue({ waiting: 1, skipped: 0 }),
        getSecretKeyHash: (secretKey: string): string => {
          return `hash-of-${secretKey}`;
        },
      },
    };
  },
);

jest.mock("../../FeatureSet/Telemetry/Utils/SnmpTrapPendingStore", () => {
  return {
    __esModule: true,
    default: {
      push: jest.fn().mockResolvedValue(undefined),
    },
  };
});

jest.mock(
  "../../FeatureSet/Telemetry/Utils/NetworkDevicePollLatestStore",
  () => {
    return {
      __esModule: true,
      default: {
        store: jest.fn().mockResolvedValue(undefined),
      },
    };
  },
);

const BULK_TYPES: Array<TelemetryType> = [
  TelemetryType.Logs,
  TelemetryType.Traces,
  TelemetryType.Metrics,
  TelemetryType.Profiles,
  TelemetryType.Syslog,
  TelemetryType.FluentLogs,
  TelemetryType.SecurityEvents,
  TelemetryType.KubernetesCostIngest,
  // Their batches staged out of the job (#12279).
  TelemetryType.SyslogStaged,
  TelemetryType.FluentLogsStaged,
  TelemetryType.SecurityEventsStaged,
  TelemetryType.KubernetesCostIngestStaged,
  TelemetryType.SessionReplay,
  TelemetryType.ProductAnalyticsEvents,
];

const MONITORING_TYPES: Array<TelemetryType> = [
  TelemetryType.ProbeIngest,
  TelemetryType.ServerMonitorIngest,
  TelemetryType.IncomingRequestIngest,
  TelemetryType.IncomingRequestPending,
  TelemetryType.TelemetryMonitorEvaluation,
];

interface QueuedJob {
  queueName: string;
  data: TelemetryIngestJobData;
  options: JSONObject;
}

function queuedJobs(): Array<QueuedJob> {
  return (Queue.addJob as unknown as jest.Mock).mock.calls.map(
    (call: Array<unknown>): QueuedJob => {
      return {
        queueName: call[0] as string,
        data: call[3] as TelemetryIngestJobData,
        options: (call[4] || {}) as JSONObject,
      };
    },
  );
}

function onlyQueuedJob(): QueuedJob {
  const jobs: Array<QueuedJob> = queuedJobs();
  expect(jobs).toHaveLength(1);
  return jobs[0]!;
}

beforeEach(() => {
  jest.clearAllMocks();
});

describe("which queue each telemetry job routes to", () => {
  test("every type of telemetry job is either bulk telemetry or monitoring work", () => {
    expect([...BULK_TYPES, ...MONITORING_TYPES].sort()).toEqual(
      Object.values(TelemetryType).sort(),
    );
  });

  test.each(BULK_TYPES)(
    "%s is classified as bulk telemetry with no priority ZSET overhead",
    (type: TelemetryType) => {
      expect(isBulkTelemetryType(type)).toBe(true);
      expect(getTelemetryJobPriority(type)).toBeUndefined();
      expect(getQueueNameForTelemetryType(type)).toBe(
        type === TelemetryType.SessionReplay
          ? QueueName.SessionReplay
          : QueueName.Telemetry,
      );
    },
  );

  test.each(MONITORING_TYPES)(
    "%s is monitoring work routed to its dedicated monitoring queue",
    (type: TelemetryType) => {
      expect(isBulkTelemetryType(type)).toBe(false);
      expect(getTelemetryJobPriority(type)).toBeUndefined();
      expect(getQueueNameForTelemetryType(type)).toBe(
        type === TelemetryType.TelemetryMonitorEvaluation
          ? QueueName.TelemetryMonitorEvaluation
          : QueueName.MonitorIngest,
      );
    },
  );

  test("a type this release does not know defaults safely to the Telemetry queue with no priority", () => {
    expect(
      getTelemetryJobPriority("a-type-of-a-newer-release" as TelemetryType),
    ).toBeUndefined();
    expect(
      getQueueNameForTelemetryType(
        "a-type-of-a-newer-release" as TelemetryType,
      ),
    ).toBe(QueueName.Telemetry);
  });
});

describe("each enqueue path routes to its dedicated queue without priority ZSET overhead", () => {
  test.each([
    TelemetryType.Logs,
    TelemetryType.Traces,
    TelemetryType.Metrics,
    TelemetryType.Profiles,
  ])(
    "an OTLP %s batch routes to QueueName.Telemetry without priority",
    async (type: TelemetryType) => {
      await TelemetryQueueService.addTelemetryIngestJob(
        {
          projectId: ObjectID.generate(),
          headers: { "content-type": "application/x-protobuf" },
          body: Buffer.from([0x0a, 0x00]),
        } as unknown as TelemetryRequest,
        type,
      );

      const job: QueuedJob = onlyQueuedJob();
      expect(job.queueName).toBe(QueueName.Telemetry);
      expect(job.data.type).toBe(type);
      expect(job.options["priority"]).toBeUndefined();
      expect(job.options["skipExistenceCheck"]).toBe(true);
    },
  );

  test.each([
    [TelemetryType.Syslog, TelemetryType.SyslogStaged],
    [TelemetryType.FluentLogs, TelemetryType.FluentLogsStaged],
    [TelemetryType.SecurityEvents, TelemetryType.SecurityEventsStaged],
  ])(
    "a %s batch routes to QueueName.Telemetry without priority, staged as %s",
    async (type: TelemetryType, stagedType: TelemetryType) => {
      await TelemetryQueueService.addTelemetryIngestJob(
        {
          projectId: ObjectID.generate(),
          headers: { "content-type": "application/json" },
          body: { message: "a line" },
        } as unknown as TelemetryRequest,
        type,
      );

      const job: QueuedJob = onlyQueuedJob();
      expect(job.queueName).toBe(QueueName.Telemetry);
      // Its batch staged out of the job (#12279).
      expect(job.data.type).toBe(stagedType);
      expect(job.data.bodyKey).toBe("telemetry:body:test-key");
      expect(job.options["priority"]).toBeUndefined();
    },
  );

  test.each(["probe-response", "monitor-test"] as const)(
    "a probe's %s routes to QueueName.MonitorIngest",
    async (jobType: "probe-response" | "monitor-test") => {
      await TelemetryQueueService.addProbeIngestJob({
        probeId: ObjectID.generate(),
        probeMonitorResponse: { monitorId: ObjectID.generate().toString() },
        jobType: jobType,
        ...(jobType === "monitor-test" ? { testId: "a-test" } : {}),
      });

      const job: QueuedJob = onlyQueuedJob();
      expect(job.queueName).toBe(QueueName.MonitorIngest);
      expect(job.data.type).toBe(TelemetryType.ProbeIngest);
      expect(job.options["priority"]).toBeUndefined();
    },
  );

  test("a probe's batched responses route to QueueName.MonitorIngest", async () => {
    await TelemetryQueueService.addProbeIngestBatchJob({
      probeId: ObjectID.generate(),
      probeMonitorResponses: [
        { monitorId: ObjectID.generate().toString() },
        { monitorId: ObjectID.generate().toString() },
      ],
    });

    const job: QueuedJob = onlyQueuedJob();
    expect(job.queueName).toBe(QueueName.MonitorIngest);
    expect(job.data.type).toBe(TelemetryType.ProbeIngest);
    expect(job.data.probeIngest?.jobType).toBe("probe-response-batch");
    expect(job.options["priority"]).toBeUndefined();
  });

  test("an SNMP trap routes to QueueName.MonitorIngest, queued alone or as its sender's batch", async () => {
    await TelemetryQueueService.addSnmpTrapIngestJob({
      probeId: ObjectID.generate(),
      snmpTrap: {},
    });
    await TelemetryQueueService.addSnmpTrapBatchJob({
      probeId: ObjectID.generate().toString(),
      sourceIpAddress: "192.0.2.10",
    });

    const jobs: Array<QueuedJob> = queuedJobs();
    expect(jobs).toHaveLength(2);

    for (const job of jobs) {
      expect(job.queueName).toBe(QueueName.MonitorIngest);
      expect(job.data.type).toBe(TelemetryType.ProbeIngest);
      expect(job.options["priority"]).toBeUndefined();
    }
  });

  test("a network device's poll routes to QueueName.MonitorIngest", async () => {
    await TelemetryQueueService.addNetworkDeviceWalkJob({
      walkRequestBody: {
        probeId: ObjectID.generate().toString(),
        networkDeviceId: ObjectID.generate().toString(),
        isOnline: true,
      },
    });

    const job: QueuedJob = onlyQueuedJob();
    expect(job.queueName).toBe(QueueName.MonitorIngest);
    expect(job.data.type).toBe(TelemetryType.ProbeIngest);
    expect(job.options["priority"]).toBeUndefined();
  });

  test("an incoming email routes to QueueName.MonitorIngest", async () => {
    await TelemetryQueueService.addIncomingEmailJob({
      secretKey: "a-monitor-secret",
      emailFrom: "alerts@example.com",
      emailTo: "monitor-a-monitor-secret@inbound.example.com",
      emailSubject: "Backup finished",
      emailBody: "OK",
    });

    const job: QueuedJob = onlyQueuedJob();
    expect(job.queueName).toBe(QueueName.MonitorIngest);
    expect(job.data.type).toBe(TelemetryType.ProbeIngest);
    expect(job.options["priority"]).toBeUndefined();
  });

  test("a server monitor's report routes to QueueName.MonitorIngest", async () => {
    await TelemetryQueueService.addServerMonitorIngestJob({
      secretKey: "a-server-secret",
      serverMonitorResponse: { hostname: "db-1" },
    });

    const job: QueuedJob = onlyQueuedJob();
    expect(job.queueName).toBe(QueueName.MonitorIngest);
    expect(job.data.type).toBe(TelemetryType.ServerMonitorIngest);
    expect(job.options["priority"]).toBeUndefined();
  });

  test("an incoming request - a heartbeat - routes to QueueName.MonitorIngest", async () => {
    await TelemetryQueueService.addIncomingRequestIngestJob({
      secretKey: "a-heartbeat-secret",
      requestHeaders: {},
      requestBody: { status: "ok" },
      requestMethod: "POST",
    });

    const jobs: Array<QueuedJob> = queuedJobs();
    expect(jobs.length).toBeGreaterThanOrEqual(1);

    for (const job of jobs) {
      expect(job.queueName).toBe(QueueName.MonitorIngest);
      expect(MONITORING_TYPES).toContain(job.data.type);
      expect(job.options["priority"]).toBeUndefined();
    }
  });

  test("a monitor's waiting incoming requests route to QueueName.MonitorIngest", async () => {
    await TelemetryQueueService.addIncomingRequestPendingJob({
      secretKeyHash: "a-hash",
    });

    const job: QueuedJob = onlyQueuedJob();
    expect(job.queueName).toBe(QueueName.MonitorIngest);
    expect(job.data.type).toBe(TelemetryType.IncomingRequestPending);
    expect(job.options["priority"]).toBeUndefined();
  });

  test("a telemetry monitor's evaluation routes to QueueName.TelemetryMonitorEvaluation", async () => {
    await TelemetryQueueService.addTelemetryMonitorEvaluationJob({
      monitorId: ObjectID.generate(),
      projectId: ObjectID.generate(),
    });

    const job: QueuedJob = onlyQueuedJob();
    expect(job.queueName).toBe(QueueName.TelemetryMonitorEvaluation);
    expect(job.data.type).toBe(TelemetryType.TelemetryMonitorEvaluation);
    expect(job.options["priority"]).toBeUndefined();
    // Its per-monitor coalescing is kept.
    expect(job.options["deduplication"]).toBeDefined();
  });

  test("a Kubernetes cost report routes to QueueName.Telemetry without priority", async () => {
    await TelemetryQueueService.addKubernetesCostIngestJob({
      projectId: ObjectID.generate(),
      costPayload: { clusterName: "prod" },
    });

    const job: QueuedJob = onlyQueuedJob();
    expect(job.queueName).toBe(QueueName.Telemetry);
    // Its report staged out of the job (#12279).
    expect(job.data.type).toBe(TelemetryType.KubernetesCostIngestStaged);
    expect(job.data.bodyKey).toBe("telemetry:body:test-key");
    expect(job.options["priority"]).toBeUndefined();
  });

  test("a session replay chunk routes to QueueName.SessionReplay without priority", async () => {
    await TelemetryQueueService.addSessionReplayIngestJob({
      projectId: ObjectID.generate(),
      appIdentifier: "web",
      body: Buffer.from("{}"),
      serverReceiveUnixMs: Date.now(),
      samplePercentageAtCapture: 100,
      countryCode: "US",
      inlineStagingMaxBytes: 1024,
    });

    const job: QueuedJob = onlyQueuedJob();
    expect(job.queueName).toBe(QueueName.SessionReplay);
    expect(job.data.type).toBe(TelemetryType.SessionReplay);
    expect(job.options["priority"]).toBeUndefined();
  });

  test("a product analytics batch routes to QueueName.Telemetry without priority", async () => {
    await TelemetryQueueService.addProductAnalyticsEventsJob({
      projectId: ObjectID.generate().toString(),
      batchId: "a-batch",
    } as unknown as Parameters<
      typeof TelemetryQueueService.addProductAnalyticsEventsJob
    >[0]);

    const job: QueuedJob = onlyQueuedJob();
    expect(job.queueName).toBe(QueueName.Telemetry);
    expect(job.data.type).toBe(TelemetryType.ProductAnalyticsEvents);
    expect(job.options["priority"]).toBeUndefined();
  });
});

/*
 * Every Queue.addJob call in TelemetryQueueService must route via
 * getQueueNameForTelemetryType(jobData.type) and avoid priority ZSET options
 * so monitoring, replay, and bulk telemetry stay cleanly isolated.
 */
describe("every job the service queues routes through getQueueNameForTelemetryType", () => {
  const source: string = fs.readFileSync(
    path.join(
      __dirname,
      "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService.ts",
    ),
    "utf8",
  );

  test("each Queue.addJob call routes via getQueueNameForTelemetryType(jobData.type) and sets no priority", () => {
    const calls: Array<string> = source.split("Queue.addJob(").slice(1);

    // A probe's single checks and its batches share one call (#12681).
    expect(calls.length).toBeGreaterThanOrEqual(13);

    for (const call of calls) {
      // The call's own arguments, up to the statement's end.
      const args: string = call.slice(0, call.indexOf(");"));

      expect(args).toContain("getQueueNameForTelemetryType(jobData.type)");
      expect(args).not.toContain("priority:");
    }
  });
});
