import QueueJobConnections from "../../../Server/Infrastructure/Postgres/QueueJobConnections";
import Queue, { QueueName } from "../../../Server/Infrastructure/Queue";
import QueueUnavailable, {
  QueueUnavailableException,
} from "../../../Server/Infrastructure/QueueUnavailable";
import Redis from "../../../Server/Infrastructure/Redis";
import logger from "../../../Server/Utils/Logger";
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
import { EventEmitter } from "events";
import { Mock } from "jest-mock";

/*
 * Which client a job is added through (#12923). One added outside a queue
 * job goes through the fail-fast client, and is refused while the queue
 * Valkey is away. One added inside a queue job, a schedule and a run at
 * startup go through BullMQ's shared client, and wait for Valkey as before.
 */

const SHARED_CONNECTION: { shared: true } = { shared: true };

class FakeClient extends EventEmitter {
  public status: string = "ready";
}

let mockFailFastClient: FakeClient | null = new FakeClient();

jest.mock("../../../Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getRedisOptions: jest.fn().mockReturnValue({}),
      getBullMQConnection: jest.fn(() => {
        return SHARED_CONNECTION;
      }),
      getBullMqFailFastClient: jest.fn(() => {
        return mockFailFastClient;
      }),
    },
  };
});

type MockBullQueue = {
  name: string;
  opts: { connection: unknown; [key: string]: unknown };
  add: Mock;
  addBulk: Mock;
  getJob: Mock;
  getRepeatableJobs: Mock;
  removeRepeatableByKey: Mock;
  clean: Mock;
  on: Mock;
  client: Promise<{ on: Mock; set: Mock; del: Mock }>;
};

const mockBullQueues: Array<MockBullQueue> = [];

jest.mock("bullmq", () => {
  return {
    __esModule: true,
    Queue: jest.fn().mockImplementation((name: unknown, opts: unknown) => {
      const instance: MockBullQueue = {
        name: String(name),
        opts: opts as MockBullQueue["opts"],
        add: jest.fn().mockResolvedValue({ id: "added" } as never),
        addBulk: jest.fn().mockImplementation((entries: unknown) => {
          return Promise.resolve(entries as Array<unknown>);
        }),
        getJob: jest.fn().mockResolvedValue(undefined as never),
        getRepeatableJobs: jest.fn().mockResolvedValue([] as never),
        removeRepeatableByKey: jest.fn().mockResolvedValue(true as never),
        clean: jest.fn().mockResolvedValue([] as never),
        on: jest.fn(),
        client: Promise.resolve({
          on: jest.fn(),
          set: jest.fn().mockResolvedValue("OK" as never),
          del: jest.fn().mockResolvedValue(1 as never),
        }),
      };
      mockBullQueues.push(instance);
      return instance;
    }),
  };
});

// The queues made for `queueName`, by the client they are on.
function queuesOf(queueName: QueueName): {
  shared: MockBullQueue;
  failFast: MockBullQueue | undefined;
} {
  const made: Array<MockBullQueue> = mockBullQueues.filter(
    (queue: MockBullQueue) => {
      return queue.name === queueName;
    },
  );

  return {
    shared: made.find((queue: MockBullQueue) => {
      return queue.opts.connection === SHARED_CONNECTION;
    })!,
    failFast: made
      .filter((queue: MockBullQueue) => {
        return queue.opts.connection === mockFailFastClient;
      })
      .pop(),
  };
}

let enqueueCounter: { add: Mock };

beforeEach(() => {
  mockFailFastClient = new FakeClient();
  QueueUnavailable.reset();

  // Queue keeps its queues for the process: what each test adds, from zero.
  for (const queue of mockBullQueues) {
    queue.add.mockClear();
    queue.addBulk.mockClear();
  }

  enqueueCounter = { add: jest.fn() };
  jest.spyOn(Telemetry, "isMetricsEnabled").mockReturnValue(true);
  jest
    .spyOn(AppMetrics, "getQueueEnqueueCounter")
    .mockReturnValue(
      enqueueCounter as unknown as ReturnType<
        typeof AppMetrics.getQueueEnqueueCounter
      >,
    );
  jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
  QueueUnavailable.reset();
});

describe("a job added outside a queue job", () => {
  test("goes through the fail-fast client, on a queue with the shared one's options", async () => {
    await Queue.addJob(QueueName.Worker, "request-job", "FromRequest", {});

    const { shared, failFast } = queuesOf(QueueName.Worker);

    expect(failFast).toBeDefined();
    expect(failFast!.add).toHaveBeenCalledTimes(1);
    expect(failFast!.add.mock.calls[0]?.[0]).toBe("FromRequest");
    expect(shared.add).not.toHaveBeenCalled();

    // The shared queue's retention and stream cap, and no second meta write.
    expect(failFast!.opts).toEqual({
      ...shared.opts,
      connection: mockFailFastClient,
      skipMetasUpdate: true,
    });
    expect(failFast!.opts["defaultJobOptions"]).toEqual(
      Queue.getFinishedJobRetention(QueueName.Worker),
    );

    // Made once for its client.
    await Queue.addJob(QueueName.Worker, "request-job-2", "FromRequest", {});
    expect(queuesOf(QueueName.Worker).failFast).toBe(failFast);
    expect(failFast!.add).toHaveBeenCalledTimes(2);
  });

  test("a batch of them too", async () => {
    await Queue.addJobs(QueueName.MonitorIngest, [
      { jobId: "a", jobName: "ProcessMonitor", data: {} },
      { jobId: "b", jobName: "ProcessMonitor", data: {} },
    ]);

    const { shared, failFast } = queuesOf(QueueName.MonitorIngest);

    expect(failFast!.addBulk).toHaveBeenCalledTimes(1);
    expect(shared.addBulk).not.toHaveBeenCalled();
  });

  test("while the queue Valkey is away, is refused with a 503, counted as not queued, and nothing is added", async () => {
    mockFailFastClient!.status = "reconnecting";
    QueueUnavailable.addWaitsAtMostMs = 20;

    await expect(
      Queue.addJob(QueueName.Telemetry, "batch", "ProcessTelemetry", {}),
    ).rejects.toBeInstanceOf(QueueUnavailableException);
    await expect(
      Queue.addJobs(QueueName.Telemetry, [
        { jobId: "c", jobName: "ProcessTelemetry", data: {} },
        { jobId: "d", jobName: "ProcessTelemetry", data: {} },
        { jobId: "e", jobName: "ProcessTelemetry", data: {} },
      ]),
    ).rejects.toBeInstanceOf(QueueUnavailableException);

    for (const queue of mockBullQueues) {
      expect(queue.add).not.toHaveBeenCalled();
      expect(queue.addBulk).not.toHaveBeenCalled();
    }

    expect(enqueueCounter.add.mock.calls).toEqual([
      [
        1,
        {
          "messaging.system": "bullmq",
          "messaging.destination.name": QueueName.Telemetry,
          outcome: "error",
        },
      ],
      [
        3,
        {
          "messaging.system": "bullmq",
          "messaging.destination.name": QueueName.Telemetry,
          outcome: "error",
        },
      ],
    ]);
  });

  test("whose add fails as the connection drops is refused the same way; any other error is left as it is", async () => {
    await Queue.addJob(QueueName.Worker, "warm", "Warm", {});
    const failFast: MockBullQueue = queuesOf(QueueName.Worker).failFast!;

    failFast.add.mockRejectedValueOnce(
      new Error(
        "Stream isn't writeable and enableOfflineQueue options is false",
      ) as never,
    );

    await expect(
      Queue.addJob(QueueName.Worker, "dropped", "Dropped", {}),
    ).rejects.toBeInstanceOf(QueueUnavailableException);

    const outOfMemory: Error = new Error(
      "OOM command not allowed when used memory > 'maxmemory'.",
    );
    failFast.add.mockRejectedValueOnce(outOfMemory as never);

    await expect(
      Queue.addJob(QueueName.Worker, "full", "Full", {}),
    ).rejects.toBe(outOfMemory);
  });

  test("whose look for the stored job it replaces fails as the connection drops is refused, counted, and adds nothing", async () => {
    await Queue.addJob(QueueName.Worker, "warm", "Warm", {});
    const failFast: MockBullQueue = queuesOf(QueueName.Worker).failFast!;

    failFast.add.mockClear();
    enqueueCounter.add.mockClear();
    failFast.getJob.mockRejectedValueOnce(
      new Error("Connection is closed.") as never,
    );

    await expect(
      Queue.addJob(QueueName.Worker, "replaces", "Replaces", {}),
    ).rejects.toBeInstanceOf(QueueUnavailableException);

    expect(failFast.add).not.toHaveBeenCalled();
    expect(enqueueCounter.add.mock.calls).toEqual([
      [
        1,
        {
          "messaging.system": "bullmq",
          "messaging.destination.name": QueueName.Worker,
          outcome: "error",
        },
      ],
    ]);
  });

  test("goes through the shared client where there is no fail-fast client (Valkey not connected here)", async () => {
    mockFailFastClient = null;

    await Queue.addJob(QueueName.Workflow, "no-client", "NoClient", {});

    const { shared, failFast } = queuesOf(QueueName.Workflow);

    expect(shared.add).toHaveBeenCalledTimes(1);
    expect(failFast).toBeUndefined();
  });
});

describe("what waits for the queue Valkey as before, through the shared client", () => {
  test("a job added inside a queue job", async () => {
    mockFailFastClient!.status = "reconnecting";

    await QueueJobConnections.runAsQueueJob(QueueName.Worker, () => {
      return Queue.addJob(QueueName.Worker, "follow-up", "FollowUp", {});
    });
    await QueueJobConnections.runAsQueueJob(QueueName.Worker, () => {
      return Queue.addJobs(QueueName.Worker, [
        { jobId: "f", jobName: "FollowUp", data: {} },
      ]);
    });

    const { shared } = queuesOf(QueueName.Worker);

    expect(shared.add).toHaveBeenCalledTimes(1);
    expect(shared.addBulk).toHaveBeenCalledTimes(1);
  });

  test("a schedule", async () => {
    mockFailFastClient!.status = "reconnecting";

    await Queue.addJob(
      QueueName.Workflow,
      "workflow-schedule",
      "WorkflowSchedule",
      {},
      { scheduleAt: "*/5 * * * *" },
    );

    const { shared } = queuesOf(QueueName.Workflow);

    expect(shared.add).toHaveBeenCalledTimes(1);
    expect(shared.add.mock.calls[0]?.[0]).toBe("WorkflowSchedule");
  });

  test("a run at startup (onceWithin)", async () => {
    mockFailFastClient!.status = "reconnecting";

    await Queue.addJob(
      QueueName.Workflow,
      "startup-run",
      "StartupRun",
      {},
      { onceWithin: { key: "startup-run", ms: 60_000 } },
    );

    const { shared } = queuesOf(QueueName.Workflow);

    expect(shared.add).toHaveBeenCalledTimes(1);
    expect(shared.add.mock.calls[0]?.[0]).toBe("StartupRun");
  });

  test("a job whose caller asks to wait for Valkey", async () => {
    mockFailFastClient!.status = "reconnecting";

    await Queue.addJob(
      QueueName.Workflow,
      "waits",
      "Waits",
      {},
      { waitsForValkey: true },
    );

    expect(queuesOf(QueueName.Workflow).shared.add).toHaveBeenCalledTimes(1);
  });

  test("a job added inside a queue job whose add fails is not turned into a refusal of its own making", async () => {
    await QueueJobConnections.runAsQueueJob(QueueName.Worker, async () => {
      await Queue.addJob(QueueName.Worker, "warm", "Warm", {});
    });
    const { shared } = queuesOf(QueueName.Worker);
    const failure: Error = new Error("ERR something else");

    shared.add.mockRejectedValueOnce(failure as never);

    await expect(
      QueueJobConnections.runAsQueueJob(QueueName.Worker, () => {
        return Queue.addJob(QueueName.Worker, "follow-up", "FollowUp", {});
      }),
    ).rejects.toBe(failure);
  });
});

test("the fail-fast client is asked for only by an add that may be refused", async () => {
  const getFailFastClient: Mock =
    Redis.getBullMqFailFastClient as unknown as Mock;
  getFailFastClient.mockClear();

  await QueueJobConnections.runAsQueueJob(QueueName.Worker, () => {
    return Queue.addJob(QueueName.Worker, "in-job", "InJob", {});
  });
  await Queue.addJob(
    QueueName.Worker,
    "schedule",
    "Schedule",
    {},
    { scheduleAt: "0 * * * *" },
  );

  expect(getFailFastClient).not.toHaveBeenCalled();

  await Queue.addJob(QueueName.Worker, "from-request", "FromRequest", {});

  expect(getFailFastClient).toHaveBeenCalledTimes(1);
});
