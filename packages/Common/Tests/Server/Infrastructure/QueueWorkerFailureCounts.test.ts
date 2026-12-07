import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { QueueJob, QueueName } from "../../../Server/Infrastructure/Queue";

/*
 * EACH JOB BULLMQ GIVES UP ON IS COUNTED BY ITS NAME (#12932).
 *
 * The queue worker's "failed" listener logs every failed try, as before,
 * and hands a job that failed for good to QueueJobFailures, which counts
 * it by queue and name for OneUptime Health. BullMQ fires "failed" on
 * every try; it sets finishedOn only when it does not try the job again,
 * so a job tried three times is counted once. A job added to remove
 * itself when done (removeOnFail) leaves no failed job in the queue, but
 * the listener still gets it, and it is counted all the same.
 */

type Handler = (...args: Array<unknown>) => void;

interface MockWorker {
  queueName: string;
  handlers: Map<string, Handler>;
  run: jest.Mock;
  emit: jest.Mock;
  on: jest.Mock;
  close: jest.Mock;
}

const mockWorkers: Array<MockWorker> = [];

jest.mock("bullmq", () => {
  return {
    __esModule: true,
    Queue: class {},
    QueueEvents: class {},
    Job: class {},
    Worker: jest.fn().mockImplementation((queueName: string) => {
      const worker: MockWorker = {
        queueName: queueName,
        handlers: new Map<string, Handler>(),
        run: jest.fn().mockImplementation(() => {
          return new Promise<void>(() => {});
        }),
        emit: jest.fn(),
        on: jest.fn(),
        close: jest.fn().mockResolvedValue(undefined),
      };
      worker.on.mockImplementation((event: unknown, handler: unknown) => {
        worker.handlers.set(event as string, handler as Handler);
        return worker;
      });
      mockWorkers.push(worker);
      return worker;
    }),
  };
});

jest.mock("../../../Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: { getRedisOptions: jest.fn().mockReturnValue({}) },
  };
});

const mockError: jest.Mock = jest.fn();

jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      info: jest.fn(),
      debug: jest.fn(),
      warn: jest.fn(),
      error: (...args: Array<unknown>): void => {
        mockError(...args);
      },
    },
  };
});

jest.mock("../../../Server/Utils/GracefulShutdown", () => {
  return {
    __esModule: true,
    default: { registerHandler: jest.fn() },
    ShutdownPriority: { Workers: 1, DataStores: 2 },
  };
});

import QueueWorker from "../../../Server/Infrastructure/QueueWorker";
import QueueJobFailures, {
  QueueJobFailure,
} from "../../../Server/Utils/InstanceHealth/QueueJobFailures";

let recordSpy: ReturnType<typeof jest.spyOn>;

// The "failed" listener of the queue's worker.
function failedListenerOf(queueName: QueueName): Handler {
  QueueWorker.getWorker(
    queueName,
    async (_job: QueueJob): Promise<void> => {},
    {
      concurrency: 10,
    },
  );

  const worker: MockWorker | undefined = mockWorkers.find(
    (each: MockWorker) => {
      return each.queueName === queueName;
    },
  );

  const listener: Handler | undefined = worker?.handlers.get("failed");

  expect(listener).toBeDefined();

  return listener!;
}

// Lets a rejected count reach its catch.
async function settle(): Promise<void> {
  await new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, 0);
  });
}

beforeEach(() => {
  mockWorkers.length = 0;
  mockError.mockClear();
  recordSpy = jest
    .spyOn(QueueJobFailures, "record")
    .mockResolvedValue(undefined as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the queue worker counts each job BullMQ gives up on", () => {
  test("by its queue and name, with its error and when it finished", () => {
    const failedListener: Handler = failedListenerOf(
      QueueName.WorkerNotifications,
    );
    const error: Error = new Error("SMTP connection refused");

    failedListener(
      {
        id: "7",
        name: "Incident:SendNotificationToSubscribers",
        attemptsMade: 3,
        finishedOn: Date.parse("2026-12-04T12:39:41.000Z"),
        opts: { attempts: 3 },
      },
      error,
    );

    expect(recordSpy).toHaveBeenCalledTimes(1);
    expect(recordSpy.mock.calls[0]?.[0]).toEqual({
      queueName: QueueName.WorkerNotifications,
      jobName: "Incident:SendNotificationToSubscribers",
      error: error,
      at: new Date("2026-12-04T12:39:41.000Z"),
    } as QueueJobFailure);

    // And logged as before.
    expect(mockError).toHaveBeenCalledWith(
      "Queue job failed: WorkerNotifications/Incident:SendNotificationToSubscribers (job 7)",
    );
    expect(mockError).toHaveBeenCalledWith(error);
  });

  test("a job that removes itself when done is counted all the same", () => {
    const failedListener: Handler = failedListenerOf(QueueName.Worker);

    failedListener(
      {
        id: "repeat:abc:1764850800000",
        name: "Cron:SendDigest",
        attemptsMade: 1,
        finishedOn: Date.parse("2026-12-04T12:00:03.000Z"),
        opts: { removeOnFail: true, removeOnComplete: true },
      },
      new Error("Monitor not found"),
    );

    expect(recordSpy).toHaveBeenCalledTimes(1);
    expect(recordSpy.mock.calls[0]?.[0]).toMatchObject({
      queueName: QueueName.Worker,
      jobName: "Cron:SendDigest",
    });
  });

  test("a job whose every try was made is counted, at the time it failed", () => {
    const failedListener: Handler = failedListenerOf(QueueName.Workflow);
    const before: number = Date.now();

    failedListener(
      { id: "9", name: "RunWorkflow", attemptsMade: 2, opts: { attempts: 2 } },
      new Error("Workflow timed out"),
    );

    expect(recordSpy).toHaveBeenCalledTimes(1);

    const at: Date = (recordSpy.mock.calls[0]?.[0] as QueueJobFailure).at;

    expect(at.getTime()).toBeGreaterThanOrEqual(before);
    expect(at.getTime()).toBeLessThanOrEqual(Date.now());
  });

  test("a try BullMQ makes again is logged, not counted yet", () => {
    const failedListener: Handler = failedListenerOf(
      QueueName.WorkerNotifications,
    );

    failedListener(
      {
        id: "8",
        name: "Incident:SendNotificationToSubscribers",
        attemptsMade: 1,
        opts: { attempts: 3 },
      },
      new Error("SMTP connection refused"),
    );

    expect(recordSpy).not.toHaveBeenCalled();
    expect(mockError).toHaveBeenCalledWith(
      "Queue job failed: WorkerNotifications/Incident:SendNotificationToSubscribers (job 8)",
    );
  });

  test("a failure BullMQ gives with no job is logged, not counted", () => {
    const failedListener: Handler = failedListenerOf(QueueName.Telemetry);

    failedListener(
      undefined,
      new Error("job stalled more than allowable limit"),
    );

    expect(recordSpy).not.toHaveBeenCalled();
    expect(mockError).toHaveBeenCalledWith(
      "Queue job failed: Telemetry/unknown (job unknown)",
    );
  });

  test("a count that cannot be written never breaks the listener", async () => {
    recordSpy.mockRejectedValue(new Error("Valkey is not connected"));

    const failedListener: Handler = failedListenerOf(QueueName.Worker);

    expect(() => {
      failedListener(
        {
          id: "10",
          name: "Cron:SendDigest",
          attemptsMade: 1,
          finishedOn: Date.now(),
          opts: {},
        },
        new Error("Monitor not found"),
      );
    }).not.toThrow();

    await settle();

    expect(recordSpy).toHaveBeenCalledTimes(1);
  });
});
