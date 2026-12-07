import { beforeEach, describe, expect, jest, test } from "@jest/globals";

/*
 * Contract under test — the /metrics/queue-size aggregation services that
 * feed the KEDA metrics-api scaler for the app and worker deployments.
 *
 * Both services must aggregate the BACKLOG (waiting + delayed) across the
 * five drained queues via Queue.getQueueBacklogSize — never the
 * active-inclusive Queue.getQueueSize. Counting active jobs made the scaler
 * treat telemetry jobs parked on the fan-in flush ack as demand, so every
 * new pod just parked more jobs and the fleet overscaled to
 * jobRate x ackLatency. These tests pin the aggregation to the
 * backlog-only source so the feedback loop cannot quietly come back.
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
};

// Monitoring + non-telemetry queues: 5 + 4 + 6 + 7 + 8 + 3 + 2 + 3 + 9 = 47.
const NON_BULK_TOTAL: number = 47;
// Bulk telemetry + session replay queues excluded when ClickHouse pushes back.
const BULK_TOTAL: number = 700_400;

beforeEach(() => {
  jest.restoreAllMocks();
  getQueueBacklogSizeMock.mockReset();
  getQueueSizeMock.mockReset();
  getQueueBacklogSizeMock.mockImplementation(async (queueName: unknown) => {
    return BACKLOG_BY_QUEUE[queueName as string] ?? 0;
  });
  jest.spyOn(TelemetryInsertBackpressure, "isActive").mockResolvedValue(false);
});

describe("AppQueueService.getQueueBacklogSize", () => {
  test("sums the backlog of all drained queues including isolated monitor and session replay queues", async () => {
    await expect(AppQueueService.getQueueBacklogSize()).resolves.toBe(
      NON_BULK_TOTAL + BULK_TOTAL,
    );
  });

  /*
   * 2026-11-27: KEDA scaled the workers from 10 to 139 on the backlog of
   * metrics ClickHouse was refusing, each new worker adding inserts. While
   * a writer marks ClickHouse as pushing back, bulk Telemetry and SessionReplay
   * queues are left out while MonitorIngest and TelemetryMonitorEvaluation stay counted.
   */
  test("leaves bulk Telemetry and SessionReplay out while ClickHouse is pushing back, and counts the rest", async () => {
    jest.spyOn(TelemetryInsertBackpressure, "isActive").mockResolvedValue(true);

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
  });

  test("reads every queue exactly once, via the backlog-only counter", async () => {
    await AppQueueService.getQueueBacklogSize();

    const queried: Array<unknown> = getQueueBacklogSizeMock.mock.calls.map(
      (call: Array<unknown>) => {
        return call[0];
      },
    );
    expect(queried.sort()).toEqual(
      [
        QueueName.Worker,
        QueueName.WorkerCritical,
        QueueName.WorkerNotifications,
        QueueName.Workflow,
        QueueName.Telemetry,
        QueueName.MonitorIngest,
        QueueName.TelemetryMonitorEvaluation,
        QueueName.SessionReplay,
        QueueName.Runbook,
        QueueName.AIInvestigation,
        QueueName.RecordCreatedFollowUp,
      ].sort(),
    );

    // The active-inclusive counter must never back the scaling metric.
    expect(getQueueSizeMock).not.toHaveBeenCalled();
  });
});

describe("WorkerQueueService.getQueueBacklogSize", () => {
  test("sums the backlog of all drained queues", async () => {
    await expect(WorkerQueueService.getQueueBacklogSize()).resolves.toBe(
      NON_BULK_TOTAL + BULK_TOTAL,
    );
  });

  test("leaves bulk Telemetry and SessionReplay out while ClickHouse is pushing back, and counts the rest", async () => {
    jest.spyOn(TelemetryInsertBackpressure, "isActive").mockResolvedValue(true);

    await expect(WorkerQueueService.getQueueBacklogSize()).resolves.toBe(
      NON_BULK_TOTAL,
    );
  });

  test("never consults the active-inclusive queue size", async () => {
    await WorkerQueueService.getQueueBacklogSize();
    expect(getQueueSizeMock).not.toHaveBeenCalled();
    expect(getQueueBacklogSizeMock).toHaveBeenCalledTimes(11);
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
