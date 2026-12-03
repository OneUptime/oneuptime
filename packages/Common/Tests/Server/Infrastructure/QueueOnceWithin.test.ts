import Queue, { QueueName } from "../../../Server/Infrastructure/Queue";

/*
 * Queue.addJob's onceWithin (#12151): a job added only if no process added
 * it under the same key within the window - the first to ask adds it, with
 * a SET NX of the key in the queue's Valkey, and the others add nothing.
 * RunCron's run at startup uses it, so the pods of a rollout run a job's
 * startup run once rather than once each.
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
  add: jest.Mock;
  client: Promise<unknown>;
};

const mockBullQueues: Map<string, MockBullQueue> = new Map<
  string,
  MockBullQueue
>();

// The queues' Valkey: SET with PX and NX, and DEL, kept in memory.
const mockKeys: Map<string, { value: string; ms: number }> = new Map();

const mockClient: {
  on: jest.Mock;
  set: jest.Mock;
  del: jest.Mock;
} = {
  on: jest.fn(),
  set: jest.fn(
    async (
      key: string,
      value: string,
      px: string,
      ms: number,
      nx: string,
    ): Promise<string | null> => {
      if (px !== "PX" || nx !== "NX") {
        throw new Error(`Unexpected SET ${px} ${nx}`);
      }

      if (mockKeys.has(key)) {
        return null;
      }

      mockKeys.set(key, { value, ms });
      return "OK";
    },
  ),
  del: jest.fn(async (key: string): Promise<number> => {
    return mockKeys.delete(key) ? 1 : 0;
  }),
};

jest.mock("bullmq", () => {
  return {
    __esModule: true,
    Queue: jest.fn().mockImplementation((name: string) => {
      const instance: MockBullQueue = {
        name,
        getRepeatableJobs: jest.fn().mockResolvedValue([]),
        removeRepeatableByKey: jest.fn().mockResolvedValue(true),
        getJob: jest.fn().mockResolvedValue(undefined),
        add: jest.fn(async (jobName: string, data: unknown) => {
          return { id: jobName, name: jobName, data };
        }),
        client: Promise.resolve(mockClient),
      };

      mockBullQueues.set(name, instance);

      return instance;
    }),
  };
});

function bullQueue(queueName: QueueName): MockBullQueue {
  Queue.getQueue(queueName);
  return mockBullQueues.get(queueName) as MockBullQueue;
}

const WINDOW_MS: number = 15 * 60 * 1000;

beforeEach(() => {
  mockKeys.clear();
  jest.clearAllMocks();
});

describe("Queue.addJob with onceWithin", () => {
  test("the first add within the window adds the job; the others add nothing", async () => {
    const queue: MockBullQueue = bullQueue(QueueName.Worker);

    for (let pod: number = 0; pod < 10; pod++) {
      await Queue.addJob(
        QueueName.Worker,
        "Monitor:KeepCurrentStateConsistent",
        "Monitor:KeepCurrentStateConsistent",
        {},
        { onceWithin: { key: "startup:Monitor:Job:18.3.0", ms: WINDOW_MS } },
      );
    }

    expect(queue.add).toHaveBeenCalledTimes(1);
    // The window: one key, in the queue's Valkey, namespaced by the queue.
    expect(Array.from(mockKeys.entries())).toEqual([
      [
        `queue:once:${QueueName.Worker}:startup:Monitor:Job:18.3.0`,
        { value: expect.any(String), ms: WINDOW_MS },
      ],
    ]);
    // Nothing is looked up or removed for the adds that add nothing.
    expect(queue.getJob).toHaveBeenCalledTimes(1);
  });

  test("an add that adds nothing still answers with the job's id and name", async () => {
    bullQueue(QueueName.Worker);
    const options: { onceWithin: { key: string; ms: number } } = {
      onceWithin: { key: "startup:Job:Alpha:1", ms: WINDOW_MS },
    };

    await Queue.addJob(QueueName.Worker, "Job:Alpha", "Job:Alpha", {}, options);
    const skipped: { id?: string; name?: string } = (await Queue.addJob(
      QueueName.Worker,
      "Job:Alpha",
      "Job:Alpha",
      {},
      options,
    )) as unknown as { id?: string; name?: string };

    expect(skipped.name).toBe("Job:Alpha");
    expect(skipped.id).toBe("Job-Alpha");
  });

  test("other keys, and other queues, have windows of their own", async () => {
    const worker: MockBullQueue = bullQueue(QueueName.Worker);

    await Queue.addJob(
      QueueName.Worker,
      "Job:Alpha",
      "Job:Alpha",
      {},
      {
        onceWithin: { key: "startup:Job:Alpha:1", ms: WINDOW_MS },
      },
    );
    await Queue.addJob(
      QueueName.Worker,
      "Job:Beta",
      "Job:Beta",
      {},
      {
        onceWithin: { key: "startup:Job:Beta:1", ms: WINDOW_MS },
      },
    );
    // A new release: a key of its own.
    await Queue.addJob(
      QueueName.Worker,
      "Job:Alpha",
      "Job:Alpha",
      {},
      {
        onceWithin: { key: "startup:Job:Alpha:2", ms: WINDOW_MS },
      },
    );

    expect(worker.add).toHaveBeenCalledTimes(3);
  });

  test("an add that fails lets the window go, so the next to ask adds it", async () => {
    const queue: MockBullQueue = bullQueue(QueueName.Worker);
    const options: { onceWithin: { key: string; ms: number } } = {
      onceWithin: { key: "startup:Job:Alpha:1", ms: WINDOW_MS },
    };

    queue.add.mockRejectedValueOnce(new Error("Valkey went away"));

    await expect(
      Queue.addJob(QueueName.Worker, "Job:Alpha", "Job:Alpha", {}, options),
    ).rejects.toThrow("Valkey went away");
    expect(mockKeys.size).toBe(0);

    await Queue.addJob(QueueName.Worker, "Job:Alpha", "Job:Alpha", {}, options);
    expect(queue.add).toHaveBeenCalledTimes(2);
    expect(mockKeys.size).toBe(1);
  });

  test("a job added without it is added every time, as before", async () => {
    const queue: MockBullQueue = bullQueue(QueueName.Worker);

    await Queue.addJob(QueueName.Worker, "Job:Alpha", "Job:Alpha", {}, {});
    await Queue.addJob(QueueName.Worker, "Job:Alpha", "Job:Alpha", {}, {});

    expect(queue.add).toHaveBeenCalledTimes(2);
    expect(mockClient.set).not.toHaveBeenCalled();
  });
});
