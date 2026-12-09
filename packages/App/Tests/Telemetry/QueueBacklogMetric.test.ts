import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * Contract under test — the /metrics/queue-size aggregation services that
 * feed the KEDA metrics-api scaler for the app, worker and critical worker
 * deployments.
 *
 * Both services must aggregate the BACKLOG (waiting + delayed) across
 * exactly the queues the process takes jobs from (WORKER_QUEUES, or its
 * role's, #12914) via Queue.getQueueBacklogSize — never the
 * active-inclusive Queue.getQueueSize. Counting active jobs made the scaler
 * treat telemetry jobs parked on the fan-in flush ack as demand, so every
 * new pod just parked more jobs and the fleet overscaled to
 * jobRate x ackLatency. These tests pin the aggregation to the
 * backlog-only source so the feedback loop cannot quietly come back. And
 * they pin it to the process's own queues: it summed eight of thirteen
 * before, whatever the process worked, so a critical worker would have
 * scaled on the telemetry it never takes.
 */

type JestMock = ReturnType<typeof jest.fn>;

const getQueueBacklogSizeMock: JestMock = jest.fn();
const getQueueSizeMock: JestMock = jest.fn();

jest.mock("Common/Server/Infrastructure/Queue", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Infrastructure/Queue",
  ) as Record<string, unknown>;
  return {
    __esModule: true,
    QueueName: actual["QueueName"],
    QueueJob: actual["QueueJob"],
    default: {
      getQueueBacklogSize: (queueName: unknown, options?: unknown): unknown => {
        return options === undefined
          ? getQueueBacklogSizeMock(queueName)
          : getQueueBacklogSizeMock(queueName, options);
      },
      getQueueSize: (queueName: unknown): unknown => {
        return getQueueSizeMock(queueName);
      },
    },
  };
});

import { QueueName } from "Common/Server/Infrastructure/Queue";
import WorkerQueues from "Common/Server/Infrastructure/WorkerQueues";
import TelemetryInsertBackpressure from "Common/Server/Utils/Telemetry/TelemetryInsertBackpressure";
import AppQueueService from "../../Services/Queue/AppQueueService";
import WorkerQueueService from "../../FeatureSet/Workers/Services/Queue/WorkerQueueService";
import TelemetryQueueService from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";

const BACKLOG_BY_QUEUE: Record<string, number> = {
  [QueueName.Worker]: 5,
  [QueueName.WorkerCritical]: 4,
  [QueueName.WorkerNotifications]: 6,
  [QueueName.Workflow]: 7,
  [QueueName.MonitorIngest]: 8,
  [QueueName.TelemetryMonitorEvaluation]: 3,
  [QueueName.Telemetry]: 700_000,
  [QueueName.SessionReplay]: 400,
  [QueueName.Runbook]: 2,
  [QueueName.AIInvestigation]: 3,
  [QueueName.RecordCreatedFollowUp]: 9,
  [QueueName.MarketingEvent]: 11,
  [QueueName.AuditLogWrite]: 30_000,
};

/*
 * Every queue but those that insert into ClickHouse in bulk:
 * 5 + 4 + 6 + 7 + 8 + 3 + 2 + 3 + 9 + 11 = 58.
 */
const NON_BULK_TOTAL: number = 58;
// Bulk telemetry + session replay queues excluded when ClickHouse pushes back.
const BULK_TOTAL: number = 700_400;
// Audit log entries, which insert into ClickHouse too.
const AUDIT_LOG_TOTAL: number = 30_000;
// Every queue.
const ALL_TOTAL: number = NON_BULK_TOTAL + BULK_TOTAL + AUDIT_LOG_TOTAL;

// The critical workers' queues (#12914).
const CRITICAL_QUEUES: Array<string> = [
  QueueName.WorkerCritical,
  QueueName.MonitorIngest,
  QueueName.TelemetryMonitorEvaluation,
  QueueName.RecordCreatedFollowUp,
];
// 4 + 8 + 3 + 9 = 24.
const CRITICAL_TOTAL: number = 24;

const ENV_KEYS: Array<string> = ["WORKER_QUEUES", "APP_ROLE"];
const originalEnv: Record<string, string | undefined> = {};

let isActiveSpy: SpyInstance<typeof TelemetryInsertBackpressure.isActive>;

// This process's settings, as it would read them as it starts.
function runAs(env: Record<string, string>): void {
  for (const [key, value] of Object.entries(env)) {
    process.env[key] = value;
  }
  WorkerQueues.reset();
}

function queriedQueues(): Array<string> {
  return getQueueBacklogSizeMock.mock.calls
    .map((call: Array<unknown>): string => {
      return call[0] as string;
    })
    .sort();
}

beforeEach(() => {
  jest.restoreAllMocks();
  getQueueBacklogSizeMock.mockReset();
  getQueueSizeMock.mockReset();
  getQueueBacklogSizeMock.mockImplementation(async (queueName: unknown) => {
    return BACKLOG_BY_QUEUE[queueName as string] ?? 0;
  });
  isActiveSpy = jest
    .spyOn(TelemetryInsertBackpressure, "isActive")
    .mockResolvedValue(false);

  for (const key of ENV_KEYS) {
    originalEnv[key] = process.env[key];
    delete process.env[key];
  }
  WorkerQueues.reset();
});

afterEach(() => {
  for (const key of ENV_KEYS) {
    if (originalEnv[key] === undefined) {
      delete process.env[key];
    } else {
      process.env[key] = originalEnv[key];
    }
  }
  WorkerQueues.reset();
});

test("every queue has a backlog here, so a queue added later is counted in these tests too", () => {
  expect(Object.keys(BACKLOG_BY_QUEUE).sort()).toEqual(
    Object.values(QueueName).sort(),
  );
});

describe("AppQueueService.getQueueBacklogSize", () => {
  test("sums the backlog of every queue this process takes jobs from: all thirteen, with no WORKER_QUEUES", async () => {
    await expect(AppQueueService.getQueueBacklogSize()).resolves.toBe(
      ALL_TOTAL,
    );
  });

  // It summed eight of the thirteen before, whatever the process worked.
  test("counts the MarketingEvent and AuditLogWrite queues, which it left out before (#12914)", async () => {
    await AppQueueService.getQueueBacklogSize();

    expect(getQueueBacklogSizeMock).toHaveBeenCalledWith(
      QueueName.MarketingEvent,
    );
    expect(getQueueBacklogSizeMock).toHaveBeenCalledWith(
      QueueName.AuditLogWrite,
    );
  });

  /*
   * 2026-11-27: KEDA scaled the workers from 10 to 139 on the backlog of
   * metrics ClickHouse was refusing, each new worker adding inserts. While
   * a writer marks ClickHouse as pushing back, bulk Telemetry and SessionReplay
   * queues are left out while MonitorIngest and TelemetryMonitorEvaluation stay counted.
   */
  test("leaves bulk Telemetry, SessionReplay and AuditLogWrite out while ClickHouse is pushing back, and counts the rest", async () => {
    isActiveSpy.mockResolvedValue(true);

    await expect(AppQueueService.getQueueBacklogSize()).resolves.toBe(
      NON_BULK_TOTAL,
    );
    expect(getQueueBacklogSizeMock).toHaveBeenCalledWith(
      QueueName.MonitorIngest,
    );
    expect(getQueueBacklogSizeMock).toHaveBeenCalledWith(
      QueueName.TelemetryMonitorEvaluation,
    );
    expect(getQueueBacklogSizeMock).not.toHaveBeenCalledWith(
      QueueName.Telemetry,
    );
    expect(getQueueBacklogSizeMock).not.toHaveBeenCalledWith(
      QueueName.SessionReplay,
    );
    expect(getQueueBacklogSizeMock).not.toHaveBeenCalledWith(
      QueueName.AuditLogWrite,
    );
  });

  test("reads every queue exactly once, via the backlog-only counter", async () => {
    await AppQueueService.getQueueBacklogSize();

    expect(queriedQueues()).toEqual(Object.values(QueueName).sort());

    // The active-inclusive counter must never back the scaling metric.
    expect(getQueueSizeMock).not.toHaveBeenCalled();
  });

  /*
   * KEDA scales the critical workers on their own backlog (#12914): paging
   * and the probes' results, never the telemetry they leave to the
   * workers, so a telemetry flood adds no critical worker, and waits on no
   * ClickHouse.
   */
  test("a critical worker counts the critical queues alone, and never asks whether ClickHouse pushes back", async () => {
    runAs({ APP_ROLE: "critical-worker" });

    await expect(AppQueueService.getQueueBacklogSize()).resolves.toBe(
      CRITICAL_TOTAL,
    );
    expect(queriedQueues()).toEqual([...CRITICAL_QUEUES].sort());
    expect(isActiveSpy).not.toHaveBeenCalled();
  });

  test("the workers beside critical workers (WORKER_QUEUES=-critical) count every other queue", async () => {
    runAs({ APP_ROLE: "worker", WORKER_QUEUES: "-critical" });

    await expect(AppQueueService.getQueueBacklogSize()).resolves.toBe(
      ALL_TOTAL - CRITICAL_TOTAL,
    );
    expect(queriedQueues()).toEqual(
      Object.values(QueueName)
        .filter((queueName: string): boolean => {
          return !CRITICAL_QUEUES.includes(queueName);
        })
        .sort(),
    );
  });

  test("a process given WORKER_QUEUES=Telemetry counts the Telemetry queue alone", async () => {
    runAs({ WORKER_QUEUES: "Telemetry" });

    await expect(AppQueueService.getQueueBacklogSize()).resolves.toBe(
      BACKLOG_BY_QUEUE[QueueName.Telemetry],
    );
    expect(queriedQueues()).toEqual([QueueName.Telemetry]);
  });
});

describe("WorkerQueueService.getQueueBacklogSize", () => {
  test("sums the backlog of every queue this process takes jobs from", async () => {
    await expect(WorkerQueueService.getQueueBacklogSize()).resolves.toBe(
      ALL_TOTAL,
    );
  });

  test("leaves bulk Telemetry, SessionReplay and AuditLogWrite out while ClickHouse is pushing back, and counts the rest", async () => {
    isActiveSpy.mockResolvedValue(true);

    await expect(WorkerQueueService.getQueueBacklogSize()).resolves.toBe(
      NON_BULK_TOTAL,
    );
  });

  test("counts the same queues as the App's endpoint, on a critical worker too", async () => {
    runAs({ APP_ROLE: "critical-worker" });

    await expect(WorkerQueueService.getQueueBacklogSize()).resolves.toBe(
      CRITICAL_TOTAL,
    );
  });

  test("never consults the active-inclusive queue size", async () => {
    await WorkerQueueService.getQueueBacklogSize();
    expect(getQueueSizeMock).not.toHaveBeenCalled();
    expect(getQueueBacklogSizeMock).toHaveBeenCalledTimes(
      Object.values(QueueName).length,
    );
    expect(getQueueBacklogSizeMock).toHaveBeenCalledWith(
      QueueName.WorkerCritical,
    );
    expect(getQueueBacklogSizeMock).toHaveBeenCalledWith(
      QueueName.WorkerNotifications,
    );
    // New incidents' and alerts' follow-up jobs (#12323) scale the workers too.
    expect(getQueueBacklogSizeMock).toHaveBeenCalledWith(
      QueueName.RecordCreatedFollowUp,
    );
  });
});

describe("TelemetryQueueService.getQueueBacklogSize", () => {
  test("aggregates all four telemetry and monitoring queues, never the active-inclusive size", async () => {
    await expect(TelemetryQueueService.getQueueBacklogSize()).resolves.toBe(
      11 + BULK_TOTAL,
    );

    expect(getQueueBacklogSizeMock).toHaveBeenCalledTimes(4);
    expect(getQueueBacklogSizeMock).toHaveBeenCalledWith(
      QueueName.MonitorIngest,
    );
    expect(getQueueBacklogSizeMock).toHaveBeenCalledWith(
      QueueName.TelemetryMonitorEvaluation,
    );
    expect(getQueueBacklogSizeMock).toHaveBeenCalledWith(QueueName.Telemetry);
    expect(getQueueBacklogSizeMock).toHaveBeenCalledWith(
      QueueName.SessionReplay,
    );
    expect(getQueueSizeMock).not.toHaveBeenCalled();
  });

  test("leaves bulk Telemetry and SessionReplay out while ClickHouse is pushing back", async () => {
    jest.spyOn(TelemetryInsertBackpressure, "isActive").mockResolvedValue(true);

    await expect(TelemetryQueueService.getQueueBacklogSize()).resolves.toBe(11);
  });
});
