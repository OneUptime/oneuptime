import Queue, {
  QueueBulkJobInput,
  QueueName,
} from "../../../Server/Infrastructure/Queue";
import Telemetry from "../../../Server/Utils/Telemetry";
import AppMetrics from "../../../Server/Utils/Telemetry/AppMetrics";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getRedisOptions: jest.fn().mockReturnValue({}),
      getBullMQConnection: jest.fn().mockReturnValue({}),
    },
  };
});

type MockBullQueue = {
  getRepeatableJobs: jest.Mock;
  removeRepeatableByKey: jest.Mock;
  getJob: jest.Mock;
  clean: jest.Mock;
  add: jest.Mock;
  addBulk: jest.Mock;
  getWaitingCount: jest.Mock;
  getDelayedCount: jest.Mock;
  getActiveCount: jest.Mock;
  getJobSchedulersCount: jest.Mock;
  client: Promise<{ on: jest.Mock }>;
};

const mockBullQueueInstances: Map<string, MockBullQueue> = new Map<
  string,
  MockBullQueue
>();

jest.mock("bullmq", () => {
  return {
    __esModule: true,
    Queue: jest.fn().mockImplementation((name: unknown) => {
      const instance: MockBullQueue = {
        getRepeatableJobs: jest.fn().mockResolvedValue([] as never),
        removeRepeatableByKey: jest.fn().mockResolvedValue(true as never),
        getJob: jest.fn().mockResolvedValue(undefined as never),
        clean: jest.fn().mockResolvedValue([] as never),
        add: jest.fn().mockResolvedValue({} as never),
        addBulk: jest.fn().mockImplementation((entries: unknown) => {
          const list: Array<{ name: string; opts?: { jobId?: string } }> =
            entries as Array<{ name: string; opts?: { jobId?: string } }>;
          return Promise.resolve(
            list.map((entry: { name: string; opts?: { jobId?: string } }) => {
              return { id: entry.opts?.jobId, name: entry.name };
            }),
          );
        }),
        getWaitingCount: jest.fn().mockResolvedValue(0 as never),
        getDelayedCount: jest.fn().mockResolvedValue(0 as never),
        getActiveCount: jest.fn().mockResolvedValue(0 as never),
        getJobSchedulersCount: jest.fn().mockResolvedValue(0 as never),
        client: Promise.resolve({ on: jest.fn() }),
      };
      mockBullQueueInstances.set(String(name), instance);
      return instance;
    }),
  };
});

describe("Queue.addJobs", () => {
  let monitorQueue: MockBullQueue;
  let workerQueue: MockBullQueue;

  beforeEach(() => {
    Queue.getQueue(QueueName.MonitorIngest);
    Queue.getQueue(QueueName.Worker);
    monitorQueue = mockBullQueueInstances.get(
      QueueName.MonitorIngest,
    ) as MockBullQueue;
    workerQueue = mockBullQueueInstances.get(QueueName.Worker) as MockBullQueue;
    monitorQueue.addBulk.mockClear();
    workerQueue.addBulk.mockClear();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("returns [] without touching BullMQ when given an empty list", async () => {
    const result: Array<unknown> = await Queue.addJobs(
      QueueName.MonitorIngest,
      [],
    );

    expect(result).toEqual([]);
    expect(monitorQueue.addBulk).not.toHaveBeenCalled();
  });

  test("enqueues all jobs in a single addBulk call with sanitized jobIds, deduplication options, and queue retry defaults", async () => {
    const inputs: Array<QueueBulkJobInput> = [
      {
        jobId: "probe:device:1",
        jobName: "ProcessTelemetry",
        data: { sequence: 1 },
        options: {
          deduplication: {
            id: "network-device-poll:probe-1:dev-1",
            keepLastIfActive: true,
          },
        },
      },
      {
        jobId: "probe:device:2",
        jobName: "ProcessTelemetry",
        data: { sequence: 2 },
        options: {
          delayInMs: 1500,
          priority: 5,
          removeWhenDone: true,
        },
      },
    ];

    const added: Array<unknown> = await Queue.addJobs(
      QueueName.MonitorIngest,
      inputs,
    );

    expect(added).toHaveLength(2);
    expect(monitorQueue.addBulk).toHaveBeenCalledTimes(1);

    const bulkEntries: Array<{
      name: string;
      data: Record<string, unknown>;
      opts: Record<string, unknown>;
    }> = monitorQueue.addBulk.mock.calls[0]![0] as Array<{
      name: string;
      data: Record<string, unknown>;
      opts: Record<string, unknown>;
    }>;

    expect(bulkEntries).toHaveLength(2);
    expect(bulkEntries[0]!.name).toBe("ProcessTelemetry");
    expect(bulkEntries[0]!.data["sequence"]).toBe(1);
    expect(bulkEntries[0]!.opts).toEqual({
      jobId: "probe-device-1",
      attempts: 3,
      backoff: { type: "exponential", delay: 5000 },
      deduplication: {
        id: "network-device-poll-probe-1-dev-1",
        keepLastIfActive: true,
      },
    });

    expect(bulkEntries[1]!.opts).toEqual({
      jobId: "probe-device-2",
      delay: 1500,
      attempts: 3,
      backoff: { type: "exponential", delay: 5000 },
      priority: 5,
      removeOnComplete: true,
      removeOnFail: true,
    });
  });

  test("uses single attempt default on non-telemetry queues", async () => {
    await Queue.addJobs(QueueName.Worker, [
      {
        jobId: "worker-job-1",
        jobName: "RunTask",
        data: { ok: true },
      },
    ]);

    const bulkEntries: Array<{ opts: Record<string, unknown> }> = workerQueue
      .addBulk.mock.calls[0]![0] as Array<{ opts: Record<string, unknown> }>;

    expect(bulkEntries[0]!.opts).toEqual({
      jobId: "worker-job-1",
    });
  });

  test("records enqueue metrics with the full batch count on success and error", async () => {
    const metricCalls: Array<{
      count: number;
      attrs: Record<string, unknown>;
    }> = [];

    jest.spyOn(Telemetry, "isMetricsEnabled").mockReturnValue(true);
    jest.spyOn(AppMetrics, "getQueueEnqueueCounter").mockReturnValue({
      add: (count: number, attrs: Record<string, unknown>): void => {
        metricCalls.push({ count, attrs });
      },
    } as unknown as ReturnType<typeof AppMetrics.getQueueEnqueueCounter>);

    await Queue.addJobs(QueueName.MonitorIngest, [
      { jobId: "j1", jobName: "ProcessTelemetry", data: {} },
      { jobId: "j2", jobName: "ProcessTelemetry", data: {} },
      { jobId: "j3", jobName: "ProcessTelemetry", data: {} },
    ]);

    expect(metricCalls).toEqual([
      {
        count: 3,
        attrs: {
          "messaging.system": "bullmq",
          "messaging.destination.name": QueueName.MonitorIngest,
          outcome: "enqueued",
        },
      },
    ]);

    metricCalls.length = 0;
    monitorQueue.addBulk.mockRejectedValueOnce(
      new Error("redis down") as never,
    );

    await expect(
      Queue.addJobs(QueueName.MonitorIngest, [
        { jobId: "j4", jobName: "ProcessTelemetry", data: {} },
        { jobId: "j5", jobName: "ProcessTelemetry", data: {} },
      ]),
    ).rejects.toThrow("redis down");

    expect(metricCalls).toEqual([
      {
        count: 2,
        attrs: {
          "messaging.system": "bullmq",
          "messaging.destination.name": QueueName.MonitorIngest,
          outcome: "error",
        },
      },
    ]);
  });
});
