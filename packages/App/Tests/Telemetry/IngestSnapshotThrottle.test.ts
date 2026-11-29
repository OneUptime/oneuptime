import IngestSnapshotThrottle, {
  DEFAULT_INGEST_SNAPSHOT_THROTTLE_MS,
  INGEST_SNAPSHOT_THROTTLE_ENV,
} from "../../FeatureSet/Telemetry/Utils/IngestSnapshotThrottle";
import OtelMetricsIngestService from "../../FeatureSet/Telemetry/Services/OtelMetricsIngestService";
import CloudResourceInstanceService from "Common/Server/Services/CloudResourceInstanceService";
import DatabaseServerService from "Common/Server/Services/DatabaseServerService";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import Redis from "Common/Server/Infrastructure/Redis";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: {
      addJob: jest.fn(),
    },
    QueueName: {
      Workflow: "Workflow",
      Worker: "Worker",
      Telemetry: "Telemetry",
      Runbook: "Runbook",
    },
  };
});

jest.mock("Common/Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: {
      hash: jest.fn(),
      verify: jest.fn(),
      generateSalt: jest.fn(),
      needsUpgrade: jest.fn(),
      applyPepper: jest.fn(),
    },
  };
});

const PROJECT_ID: ObjectID = ObjectID.generate();
const CLOUD_RESOURCE_ID: string = "44444444-4444-4444-8444-444444444444";
const DATABASE_ID: ObjectID = ObjectID.generate();

/* eslint-disable @typescript-eslint/no-explicit-any */
const metricsService: Record<string, any> =
  OtelMetricsIngestService as unknown as Record<string, any>;
/* eslint-enable @typescript-eslint/no-explicit-any */

describe("IngestSnapshotThrottle", () => {
  let prevThrottleEnv: string | undefined;
  let prevJestWorkerId: string | undefined;

  beforeEach(() => {
    prevThrottleEnv = process.env[INGEST_SNAPSHOT_THROTTLE_ENV];
    prevJestWorkerId = process.env["JEST_WORKER_ID"];
    IngestSnapshotThrottle.reset();
  });

  afterEach(() => {
    if (prevThrottleEnv === undefined) {
      delete process.env[INGEST_SNAPSHOT_THROTTLE_ENV];
    } else {
      process.env[INGEST_SNAPSHOT_THROTTLE_ENV] = prevThrottleEnv;
    }

    if (prevJestWorkerId === undefined) {
      delete process.env["JEST_WORKER_ID"];
    } else {
      process.env["JEST_WORKER_ID"] = prevJestWorkerId;
    }

    IngestSnapshotThrottle.reset();
    jest.restoreAllMocks();
  });

  test("defaults to 60s in production and honors INGEST_SNAPSHOT_THROTTLE_MS overrides", () => {
    delete process.env[INGEST_SNAPSHOT_THROTTLE_ENV];
    delete process.env["JEST_WORKER_ID"];
    expect(IngestSnapshotThrottle.getThrottleMs()).toBe(
      DEFAULT_INGEST_SNAPSHOT_THROTTLE_MS,
    );

    process.env[INGEST_SNAPSHOT_THROTTLE_ENV] = "0";
    expect(IngestSnapshotThrottle.getThrottleMs()).toBe(0);

    process.env[INGEST_SNAPSHOT_THROTTLE_ENV] = "45000";
    expect(IngestSnapshotThrottle.getThrottleMs()).toBe(45_000);
  });

  test("coalesces repeated unchanged snapshots within 60s, admits structural changes, and retries after release", async () => {
    process.env[INGEST_SNAPSHOT_THROTTLE_ENV] = "60000";
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    const fpRunning: string = IngestSnapshotThrottle.computeFingerprint([
      "web-1",
      true,
    ]);
    const fpStopped: string = IngestSnapshotThrottle.computeFingerprint([
      "web-1",
      false,
    ]);

    // First write is due.
    expect(
      await IngestSnapshotThrottle.shouldWrite({
        namespace: "vm",
        entityKey: "vm-1",
        fingerprint: fpRunning,
      }),
    ).toBe(true);
    IngestSnapshotThrottle.markWritten({
      namespace: "vm",
      entityKey: "vm-1",
      fingerprint: fpRunning,
    });

    // Repeated unchanged scrape within 60s is skipped.
    expect(
      await IngestSnapshotThrottle.shouldWrite({
        namespace: "vm",
        entityKey: "vm-1",
        fingerprint: fpRunning,
      }),
    ).toBe(false);

    // Structural state change (VM powered off) bypasses the throttle immediately.
    expect(
      await IngestSnapshotThrottle.shouldWrite({
        namespace: "vm",
        entityKey: "vm-1",
        fingerprint: fpStopped,
      }),
    ).toBe(true);
    IngestSnapshotThrottle.markWritten({
      namespace: "vm",
      entityKey: "vm-1",
      fingerprint: fpStopped,
    });

    // After release (e.g. failed Postgres write), the exact same fingerprint retries immediately.
    await IngestSnapshotThrottle.release({
      namespace: "vm",
      entityKey: "vm-1",
    });
    expect(
      await IngestSnapshotThrottle.shouldWrite({
        namespace: "vm",
        entityKey: "vm-1",
        fingerprint: fpStopped,
      }),
    ).toBe(true);
  });

  test("coordinates across pods via Redis GlobalCache.setStringIfChanged and populates L1 on skip", async () => {
    process.env[INGEST_SNAPSHOT_THROTTLE_ENV] = "60000";
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    const setIfChanged: jest.SpiedFunction<
      typeof GlobalCache.setStringIfChanged
    > = jest
      .spyOn(GlobalCache, "setStringIfChanged")
      .mockResolvedValueOnce(false);
    const deleteKey: jest.SpiedFunction<typeof GlobalCache.deleteKey> = jest
      .spyOn(GlobalCache, "deleteKey")
      .mockResolvedValue(undefined);

    const fp: string = IngestSnapshotThrottle.computeFingerprint(["pod-a"]);

    // Another pod already wrote this fingerprint -> Redis returns false -> skipped & memoized in L1.
    expect(
      await IngestSnapshotThrottle.shouldWrite({
        namespace: "k8s-resource",
        entityKey: "cluster-1:Pod:default:pod-a",
        fingerprint: fp,
      }),
    ).toBe(false);
    expect(setIfChanged).toHaveBeenCalledTimes(1);

    // Subsequent call in same pod hits L1 directly (0 Redis calls).
    expect(
      await IngestSnapshotThrottle.shouldWrite({
        namespace: "k8s-resource",
        entityKey: "cluster-1:Pod:default:pod-a",
        fingerprint: fp,
      }),
    ).toBe(false);
    expect(setIfChanged).toHaveBeenCalledTimes(1);

    await IngestSnapshotThrottle.release({
      namespace: "k8s-resource",
      entityKey: "cluster-1:Pod:default:pod-a",
    });
    expect(deleteKey).toHaveBeenCalledTimes(1);
  });

  test("OtelMetricsIngestService throttles repeated CloudResourceInstance and DatabaseEngineReadings write-backs within 60s", async () => {
    process.env[INGEST_SNAPSHOT_THROTTLE_ENV] = "60000";
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    const recordInstance: jest.SpiedFunction<
      typeof CloudResourceInstanceService.recordInstance
    > = jest
      .spyOn(CloudResourceInstanceService, "recordInstance")
      .mockResolvedValue(undefined as never);

    const buildCloudBuffer: (
      cpu: number,
    ) => Map<string, Map<string, unknown>> = (
      cpu: number,
    ): Map<string, Map<string, unknown>> => {
      return new Map([
        [
          CLOUD_RESOURCE_ID,
          new Map([
            [
              "task-1",
              {
                instanceName: "task-1",
                cpu: { value: cpu, rank: 2, observedAt: new Date() },
                memory: { value: 1024, rank: 2, observedAt: new Date() },
              },
            ],
          ]),
        ],
      ]);
    };

    // First flush writes to Postgres.
    await metricsService["flushCloudResourceSnapshotBuffer"]({
      projectId: PROJECT_ID,
      buffer: buildCloudBuffer(25),
    });
    expect(recordInstance).toHaveBeenCalledTimes(1);

    // Second scrape 10s later with fluctuating CPU gauge is skipped by the 60s throttle.
    await metricsService["flushCloudResourceSnapshotBuffer"]({
      projectId: PROJECT_ID,
      buffer: buildCloudBuffer(27),
    });
    expect(recordInstance).toHaveBeenCalledTimes(1);

    // Reset simulates TTL expiry -> writes again.
    IngestSnapshotThrottle.reset();
    await metricsService["flushCloudResourceSnapshotBuffer"]({
      projectId: PROJECT_ID,
      buffer: buildCloudBuffer(30),
    });
    expect(recordInstance).toHaveBeenCalledTimes(2);

    // DatabaseEngineReadings: repeated scrapes for same database + instance throttle to 1 write.
    const recordEngineReadings: jest.SpiedFunction<
      typeof DatabaseServerService.recordEngineReadings
    > = jest
      .spyOn(DatabaseServerService, "recordEngineReadings")
      .mockResolvedValue(true);

    const makeDbBuffer: (
      backends: number,
    ) => Map<string, Map<string, unknown>> = (
      backends: number,
    ): Map<string, Map<string, unknown>> => {
      const buffer: Map<string, Map<string, unknown>> = new Map();
      metricsService["bufferDatabaseEngineReadings"]({
        buffer,
        databaseServerId: DATABASE_ID,
        resourceAttributes: [
          { key: "db.system.name", value: { stringValue: "postgresql" } },
          {
            key: "server.address",
            value: { stringValue: "orders-db.internal" },
          },
          { key: "server.port", value: { intValue: "5432" } },
          {
            key: "oneuptime.database.agent",
            value: { stringValue: "true" },
          },
        ],
        scopeMetrics: [
          {
            metrics: [
              {
                name: "postgresql.backends",
                sum: {
                  dataPoints: [
                    {
                      attributes: [] as Array<JSONObject>,
                      asInt: String(backends),
                    },
                  ],
                },
              },
            ],
          },
        ],
      });
      return buffer;
    };

    await metricsService["flushDatabaseEngineReadings"]({
      buffer: makeDbBuffer(10),
    });
    await metricsService["flushDatabaseEngineReadings"]({
      buffer: makeDbBuffer(12),
    });
    expect(recordEngineReadings).toHaveBeenCalledTimes(1);
  });
});
