import Queue, { QueueName } from "../../../Server/Infrastructure/Queue";
import logger from "../../../Server/Utils/Logger";

/*
 * A queue whose schedules its owner keeps (#12147): the Workflow queue, whose
 * schedules belong to the Workflow rows, and are kept in step with them by
 * one process at a time (App: WorkflowScheduleReconciler).
 *
 *   - Queue.putSchedule puts one schedule in place without reading the
 *     queue's whole repeat set, as addJob does for each one it adds: the
 *     owner read the set once for all of them and says which entries the new
 *     one replaces.
 *   - Queue.setReconnectHandler: when Valkey comes back, the owner's handler
 *     runs in place of the replay of what this process registered, and no
 *     process keeps such a registry for the queue. With every process
 *     replaying its own, a Valkey restart re-added every schedule once per
 *     process, and a process re-added schedules other processes had changed.
 *
 * All the queues share one Valkey client, as in production, and so one
 * "ready" listener.
 */

jest.mock("../../../Server/Utils/Logger");

jest.mock("../../../Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: { getRedisOptions: jest.fn().mockReturnValue({}) },
  };
});

type MockBullQueue = {
  name: string;
  getRepeatableJobs: jest.Mock;
  removeRepeatableByKey: jest.Mock;
  getJob: jest.Mock;
  clean: jest.Mock;
  add: jest.Mock;
  client: Promise<unknown>;
};

const mockCalls: Array<string> = [];
const mockBullQueues: Map<string, MockBullQueue> = new Map<
  string,
  MockBullQueue
>();

const mockSharedClient: {
  on: jest.Mock;
  pipeline: jest.Mock;
} = {
  on: jest.fn(),
  // The Worker queue's schedule claims (QueueScheduleClaims.test.ts).
  pipeline: jest.fn(() => {
    const pipeline: {
      set: () => unknown;
      exec: () => Promise<Array<unknown>>;
    } = {
      set: () => {
        return pipeline;
      },
      exec: async () => {
        return [];
      },
    };
    return pipeline;
  }),
};

jest.mock("bullmq", () => {
  return {
    __esModule: true,
    Queue: jest.fn().mockImplementation((name: string) => {
      const instance: MockBullQueue = {
        name,
        getRepeatableJobs: jest.fn().mockResolvedValue([]),
        removeRepeatableByKey: jest.fn(async (key: string) => {
          mockCalls.push(`remove ${name} ${key}`);
          return true;
        }),
        getJob: jest.fn().mockResolvedValue(undefined),
        clean: jest.fn().mockResolvedValue([]),
        add: jest.fn(
          async (
            jobName: string,
            _data: unknown,
            opts: { repeat?: { pattern?: string } },
          ) => {
            mockCalls.push(`add ${name} ${jobName}`);
            return {
              name: jobName,
              repeatJobKey: `key-of-${jobName}-${opts.repeat?.pattern}`,
            };
          },
        ),
        client: Promise.resolve(mockSharedClient),
      };

      mockBullQueues.set(name, instance);

      return instance;
    }),
  };
});

type QueueInternals = {
  repeatableJobs: Record<string, Record<string, unknown> | undefined>;
  reconnectHandlers: Record<string, unknown>;
  scheduleClaimRefreshTimer: ReturnType<typeof setInterval> | null;
};

const internals: QueueInternals = Queue as unknown as QueueInternals;

function bullQueue(queueName: QueueName): MockBullQueue {
  Queue.getQueue(queueName);
  return mockBullQueues.get(queueName) as MockBullQueue;
}

async function settle(): Promise<void> {
  await new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, 0);
  });
}

// The one "ready" listener every queue's reconnect goes through.
async function valkeyReconnects(): Promise<void> {
  await settle();

  const onReady: Array<unknown> | undefined =
    mockSharedClient.on.mock.calls.find((call: Array<unknown>) => {
      return call[0] === "ready";
    });

  expect(onReady).toBeDefined();
  await (onReady![1] as () => Promise<void>)();
}

const WORKFLOW_ID: string = "6ba7b810-9dad-41d1-80b4-00c04fd430c9";

beforeEach(() => {
  internals.repeatableJobs = {};
  internals.reconnectHandlers = {};
  mockCalls.length = 0;

  for (const queue of mockBullQueues.values()) {
    queue.getRepeatableJobs.mockClear();
    queue.removeRepeatableByKey.mockClear();
    queue.add.mockClear();
  }

  jest.mocked(logger.error).mockClear();
});

afterAll(() => {
  internals.reconnectHandlers = {};

  if (internals.scheduleClaimRefreshTimer) {
    clearInterval(internals.scheduleClaimRefreshTimer);
    internals.scheduleClaimRefreshTimer = null;
  }
});

describe("Queue.putSchedule", () => {
  test("adds the schedule as addJob does, without reading the repeat set", async () => {
    const queue: MockBullQueue = bullQueue(QueueName.Workflow);

    const job: { repeatJobKey?: string } = (await Queue.putSchedule(
      QueueName.Workflow,
      {
        jobId: WORKFLOW_ID,
        jobName: WORKFLOW_ID,
        data: { workflowId: WORKFLOW_ID },
        scheduleAt: "*/5 * * * *",
      },
    )) as { repeatJobKey?: string };

    expect(queue.getRepeatableJobs).not.toHaveBeenCalled();
    expect(queue.removeRepeatableByKey).not.toHaveBeenCalled();
    expect(queue.add).toHaveBeenCalledTimes(1);
    expect(queue.add).toHaveBeenCalledWith(
      WORKFLOW_ID,
      // A repeatable job's data carries no trace context, as with addJob.
      { workflowId: WORKFLOW_ID },
      {
        jobId: WORKFLOW_ID,
        // One schedule per id, whichever process adds it.
        repeat: { pattern: "*/5 * * * *", jobId: WORKFLOW_ID },
      },
    );
    expect(job.repeatJobKey).toBe(`key-of-${WORKFLOW_ID}-*/5 * * * *`);
  });

  test("takes off the entries it replaces first, each once, by their keys as given", async () => {
    await Queue.putSchedule(QueueName.Workflow, {
      jobId: WORKFLOW_ID,
      jobName: WORKFLOW_ID,
      data: {},
      scheduleAt: "0 * * * *",
      // A key is BullMQ's own and is never sanitized, colons and all.
      replaceKeys: ["old:key:1", "old:key:2", "old:key:1"],
    });

    expect(mockCalls).toEqual([
      "remove Workflow old:key:1",
      "remove Workflow old:key:2",
      `add Workflow ${WORKFLOW_ID}`,
    ]);
  });

  test("sanitizes the job id as addJob does", async () => {
    await Queue.putSchedule(QueueName.Workflow, {
      jobId: "a:b",
      jobName: "a:b",
      data: {},
      scheduleAt: "0 * * * *",
    });

    expect(bullQueue(QueueName.Workflow).add).toHaveBeenCalledWith(
      "a:b",
      {},
      { jobId: "a-b", repeat: { pattern: "0 * * * *", jobId: "a-b" } },
    );
  });

  test("an add Valkey refuses is thrown to the caller", async () => {
    bullQueue(QueueName.Workflow).add.mockRejectedValueOnce(
      new Error("Connection is closed."),
    );

    await expect(
      Queue.putSchedule(QueueName.Workflow, {
        jobId: WORKFLOW_ID,
        jobName: WORKFLOW_ID,
        data: {},
        scheduleAt: "0 * * * *",
      }),
    ).rejects.toThrow("Connection is closed.");
  });

  test("keeps nothing to re-add on reconnect", async () => {
    await Queue.putSchedule(QueueName.Workflow, {
      jobId: WORKFLOW_ID,
      jobName: WORKFLOW_ID,
      data: {},
      scheduleAt: "0 * * * *",
    });

    expect(internals.repeatableJobs[QueueName.Workflow]).toBeUndefined();
  });
});

describe("Queue.setReconnectHandler", () => {
  test("a schedule addJob adds to such a queue is kept in no registry, and is not re-added by this process on reconnect", async () => {
    const handler: jest.Mock = jest.fn(async () => {});
    Queue.setReconnectHandler(QueueName.Workflow, handler);

    await Queue.addJob(
      QueueName.Workflow,
      WORKFLOW_ID,
      WORKFLOW_ID,
      {},
      {
        scheduleAt: "0 * * * *",
      },
    );

    expect(internals.repeatableJobs[QueueName.Workflow]).toBeUndefined();
    expect(bullQueue(QueueName.Workflow).add).toHaveBeenCalledTimes(1);

    bullQueue(QueueName.Workflow).add.mockClear();
    await valkeyReconnects();

    expect(handler).toHaveBeenCalledTimes(1);
    expect(bullQueue(QueueName.Workflow).add).not.toHaveBeenCalled();
  });

  test("what this process registered before the handler was set is let go of too", async () => {
    await Queue.addJob(
      QueueName.Workflow,
      WORKFLOW_ID,
      WORKFLOW_ID,
      {},
      {
        scheduleAt: "0 * * * *",
      },
    );
    expect(internals.repeatableJobs[QueueName.Workflow]).toBeDefined();

    Queue.setReconnectHandler(QueueName.Workflow, async () => {});

    expect(internals.repeatableJobs[QueueName.Workflow]).toBeUndefined();

    bullQueue(QueueName.Workflow).add.mockClear();
    await valkeyReconnects();
    expect(bullQueue(QueueName.Workflow).add).not.toHaveBeenCalled();
  });

  test("the other queues on the client still re-add what this process registered", async () => {
    Queue.setReconnectHandler(QueueName.Workflow, async () => {});

    await Queue.addJob(
      QueueName.Worker,
      "Cron:Job",
      "Cron:Job",
      {},
      {
        scheduleAt: "*/5 * * * *",
      },
    );

    bullQueue(QueueName.Worker).add.mockClear();
    await valkeyReconnects();

    expect(bullQueue(QueueName.Worker).add).toHaveBeenCalledWith(
      "Cron:Job",
      {},
      expect.objectContaining({
        repeat: { pattern: "*/5 * * * *", jobId: "Cron-Job" },
      }),
    );
  });

  test("a handler that fails is logged, and the other queues are still re-added", async () => {
    Queue.setReconnectHandler(QueueName.Workflow, async () => {
      throw new Error("Postgres unreachable");
    });

    await Queue.addJob(
      QueueName.Worker,
      "Cron:Job",
      "Cron:Job",
      {},
      {
        scheduleAt: "*/5 * * * *",
      },
    );

    // The Workflow queue first, so its failure comes before the Worker's re-add.
    bullQueue(QueueName.Workflow);
    bullQueue(QueueName.Worker).add.mockClear();
    await valkeyReconnects();

    expect(logger.error).toHaveBeenCalledWith(
      "Could not put the schedules of queue Workflow back after Valkey reconnected",
    );
    expect(bullQueue(QueueName.Worker).add).toHaveBeenCalledTimes(1);
  });

  test("a queue without one replays its registry as before", async () => {
    await Queue.addJob(
      QueueName.Workflow,
      WORKFLOW_ID,
      WORKFLOW_ID,
      {},
      {
        scheduleAt: "0 * * * *",
      },
    );

    bullQueue(QueueName.Workflow).add.mockClear();
    await valkeyReconnects();

    expect(bullQueue(QueueName.Workflow).add).toHaveBeenCalledTimes(1);
  });
});
