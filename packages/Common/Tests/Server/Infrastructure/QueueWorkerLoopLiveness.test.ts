import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock } from "jest-mock";
import { QueueJob, QueueName } from "../../../Server/Infrastructure/Queue";
import QueueWorker from "../../../Server/Infrastructure/QueueWorker";
import GracefulShutdown from "../../../Server/Utils/GracefulShutdown";
import logger from "../../../Server/Utils/Logger";
import ProcessLiveness from "../../../Server/Utils/ProcessLiveness";

/*
 * #12922: a queue worker's loop that ended - BullMQ's Worker.run() settled
 * while nothing closed the worker - only emitted an "error" event. The queue
 * was no longer consumed by this process, and /status/live could not see it.
 * Now such a loop fails liveness, naming the queue, so Kubernetes restarts
 * the container. BullMQ retries a lost Valkey connection inside the loop, so
 * an outage does not end it.
 */

interface MockWorker {
  queueName: string;
  run: Mock<() => Promise<void>>;
  emit: Mock<(event: string, ...args: Array<unknown>) => boolean>;
  on: Mock<(event: string, listener: unknown) => void>;
  close: Mock<() => Promise<void>>;
  closing: Promise<void> | undefined;
}

const mockWorkers: Array<MockWorker> = [];

// What the next worker's run() does.
let mockRun: (worker: MockWorker) => Promise<void> = () => {
  return new Promise<void>(() => {});
};

jest.mock("bullmq", () => {
  return {
    __esModule: true,
    Queue: class {},
    QueueEvents: class {},
    Job: class {},
    Worker: jest.fn().mockImplementation((queueName: unknown) => {
      const worker: MockWorker = {
        queueName: queueName as string,
        run: jest.fn(() => {
          return mockRun(worker);
        }),
        emit: jest.fn(() => {
          return true;
        }),
        on: jest.fn(),
        close: jest.fn(() => {
          return Promise.resolve();
        }),
        closing: undefined,
      };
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

jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      info: jest.fn(),
      debug: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

jest.mock("../../../Server/Utils/GracefulShutdown", () => {
  return {
    __esModule: true,
    default: {
      registerHandler: jest.fn(),
      isInProgress: jest.fn(() => {
        return false;
      }),
    },
    ShutdownPriority: { Workers: 20, DataStores: 40 },
  };
});

const errorLog: Mock<(message: unknown) => void> =
  logger.error as unknown as Mock<(message: unknown) => void>;
const isInProgress: Mock<() => boolean> =
  GracefulShutdown.isInProgress as unknown as Mock<() => boolean>;

function build(queueName: QueueName): MockWorker {
  QueueWorker.getWorker(
    queueName,
    async (_job: QueueJob): Promise<void> => {},
    {
      concurrency: 10,
    },
  );

  return mockWorkers[mockWorkers.length - 1]!;
}

// Lets a settled run() reach what follows it.
async function settle(): Promise<void> {
  await new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, 0);
  });
}

describe("a queue worker's loop and /status/live", () => {
  beforeAll(() => {
    // Workers built from now on run at once.
    QueueWorker.startProcessingJobs();
  });

  beforeEach(() => {
    mockWorkers.length = 0;
    errorLog.mockClear();
    isInProgress.mockReturnValue(false);
    mockRun = () => {
      return new Promise<void>(() => {});
    };
  });

  afterEach(() => {
    ProcessLiveness.reset();
  });

  test("a loop that keeps running leaves liveness alone", async () => {
    build(QueueName.Worker);
    await settle();

    expect(ProcessLiveness.whyNotLive()).toBeNull();
    expect(errorLog).not.toHaveBeenCalled();
  });

  test("a loop that fails while nothing closes its worker fails liveness, naming the queue and why", async () => {
    const failure: Error = new Error("Connection is closed.");

    mockRun = () => {
      return Promise.reject(failure);
    };

    const worker: MockWorker = build(QueueName.Telemetry);
    await settle();

    // As BullMQ's own autorun reports it.
    expect(worker.emit).toHaveBeenCalledWith("error", failure);
    expect(ProcessLiveness.whyNotLive()).toBe(
      "the queue worker for Telemetry stopped taking jobs: Connection is closed",
    );
    expect(errorLog).toHaveBeenCalledWith(
      "Queue worker for Telemetry stopped taking jobs: Connection is closed. Its jobs wait until this process restarts: /status/live fails from now on, so Kubernetes restarts it.",
    );
  });

  test("a loop that returns while nothing closes its worker fails liveness too", async () => {
    mockRun = () => {
      return Promise.resolve();
    };

    build(QueueName.Workflow);
    await settle();

    expect(ProcessLiveness.whyNotLive()).toBe(
      "the queue worker for Workflow stopped taking jobs",
    );
  });

  test("a loop that ends because its worker is closing does not", async () => {
    mockRun = (worker: MockWorker) => {
      worker.closing = Promise.resolve();
      return Promise.resolve();
    };

    build(QueueName.Worker);
    await settle();

    expect(ProcessLiveness.whyNotLive()).toBeNull();
    expect(errorLog).not.toHaveBeenCalled();
  });

  test("a loop that ends as the process shuts down does not", async () => {
    isInProgress.mockReturnValue(true);
    mockRun = () => {
      return Promise.resolve();
    };

    build(QueueName.Worker);
    await settle();

    expect(ProcessLiveness.whyNotLive()).toBeNull();
  });
});
