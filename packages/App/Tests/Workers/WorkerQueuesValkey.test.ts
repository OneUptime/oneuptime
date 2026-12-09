/*
 * A process given WORKER_QUEUES takes jobs from those queues alone: on a
 * real Valkey and real BullMQ (#12914).
 *
 * Every process that ran queue workers took jobs from every queue, so the
 * processes that page the on-call also decoded and stored the bulk
 * telemetry, and a telemetry flood slowed paging. A telemetry consumer
 * (WORKER_QUEUES=Telemetry) now registers no WorkerCritical consumer, so
 * BullMQ's count of that queue's workers is the critical workers' alone.
 *
 * Two processes, one after the other, as two pods would start: each builds
 * a worker for every queue, as the feature sets and ProcessTelemetry do,
 * and QueueWorker builds only those its WORKER_QUEUES names.
 *
 * It needs Valkey: CI's test-setup.sh starts one and `npm test` exports its
 * settings from config.env. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16414:6379 valkey/valkey:9.1-alpine
 *   VALKEY_HOST=localhost VALKEY_PORT=16414 \
 *     npx jest Tests/Workers/WorkerQueuesValkey.test.ts
 *
 * Every queue has a name of its own here, removed afterwards, so parallel
 * Jest workers sharing one Valkey cannot count each other's workers.
 */
jest.mock("Common/Server/Infrastructure/Queue", () => {
  type QueueModule = {
    default: unknown;
    QueueName: Record<string, string>;
  };

  const actual: QueueModule = jest.requireActual(
    "Common/Server/Infrastructure/Queue",
  ) as QueueModule;

  const suffix: string = `${process.pid}-${Date.now()}`;

  for (const key of Object.keys(actual.QueueName)) {
    actual.QueueName[key] = `WorkerQueuesTest-${key}-${suffix}`;
  }

  return {
    __esModule: true,
    default: actual.default,
    QueueName: actual.QueueName,
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      trace: jest.fn(),
    },
  };
});

import Queue, { QueueJob, QueueName } from "Common/Server/Infrastructure/Queue";
import QueueWorker from "Common/Server/Infrastructure/QueueWorker";
import WorkerQueues from "Common/Server/Infrastructure/WorkerQueues";
import Redis from "Common/Server/Infrastructure/Redis";
import { CRITICAL_WORKER_QUEUES } from "Common/Types/Queue/WorkerQueues";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

type BullWorker = NonNullable<ReturnType<typeof QueueWorker.getWorker>>;

const workers: Array<BullWorker> = [];

// The job ids the critical worker was handed.
const takenByCriticalWorker: Array<string> = [];

const savedWorkerQueues: string | undefined = process.env["WORKER_QUEUES"];

function sleep(ms: number): Promise<void> {
  return new Promise((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

async function waitFor(
  what: string,
  condition: () => boolean | Promise<boolean>,
  timeoutInMs: number = 15000,
): Promise<void> {
  const deadline: number = Date.now() + timeoutInMs;

  while (!(await condition())) {
    if (Date.now() > deadline) {
      throw new Error(`Timed out waiting for ${what}`);
    }

    await sleep(50);
  }
}

// The queue each QueueName names here: renamed, by its own name.
function queueNamed(name: string): QueueName {
  return (QueueName as unknown as Record<string, QueueName>)[name]!;
}

/*
 * A process started with this WORKER_QUEUES: it builds a worker for every
 * queue, and QueueWorker builds those the setting names.
 */
function startProcess(
  workerQueues: string,
  onJob: (queueName: QueueName, job: QueueJob) => void,
): Array<QueueName> {
  process.env["WORKER_QUEUES"] = workerQueues;
  WorkerQueues.reset();

  const built: Array<QueueName> = [];

  for (const queueName of Object.values(QueueName)) {
    const worker: BullWorker | null = QueueWorker.getWorker(
      queueName,
      async (job: QueueJob): Promise<void> => {
        onJob(queueName, job);
      },
      { concurrency: 2 },
    );

    if (worker) {
      workers.push(worker);
      built.push(queueName);
    }
  }

  return built;
}

async function workersCount(queueName: QueueName): Promise<number> {
  return await Queue.getQueue(queueName).getWorkersCount();
}

jest.setTimeout(60_000);

beforeAll(async () => {
  await Redis.connect();

  // As a started server does: its workers take jobs (QueueWorker).
  QueueWorker.startProcessingJobs();
});

afterAll(async () => {
  await Promise.all(
    workers.map((worker: BullWorker) => {
      return worker.close();
    }),
  );

  for (const queueName of Object.values(QueueName)) {
    const queue: ReturnType<typeof Queue.getQueue> = Queue.getQueue(queueName);
    await queue.obliterate({ force: true });
    await queue.close();
  }

  if (savedWorkerQueues === undefined) {
    delete process.env["WORKER_QUEUES"];
  } else {
    process.env["WORKER_QUEUES"] = savedWorkerQueues;
  }

  WorkerQueues.reset();

  await Redis.disconnect();
});

describe("WORKER_QUEUES on a real Valkey", () => {
  test("a telemetry consumer registers no WorkerCritical consumer; the critical worker's is the only one", async () => {
    const telemetry: QueueName = queueNamed("Telemetry");
    const workerCritical: QueueName = queueNamed("WorkerCritical");
    const criticalQueues: Array<QueueName> =
      CRITICAL_WORKER_QUEUES.map(queueNamed);

    // A telemetry consumer: WORKER_QUEUES=Telemetry.
    expect(startProcess(telemetry, () => {})).toEqual([telemetry]);

    await waitFor("the telemetry worker to connect", async () => {
      return (await workersCount(telemetry)) === 1;
    });

    expect(await workersCount(workerCritical)).toBe(0);

    // A critical worker: the critical queues alone.
    expect(
      startProcess(
        criticalQueues.join(","),
        (queueName: QueueName, job: QueueJob): void => {
          if (queueName === workerCritical) {
            takenByCriticalWorker.push(String(job.id));
          }
        },
      ).sort(),
    ).toEqual([...criticalQueues].sort());

    for (const queueName of criticalQueues) {
      await waitFor(
        `the critical worker on ${queueName} to connect`,
        async () => {
          return (await workersCount(queueName)) === 1;
        },
      );
    }

    // Each queue counts the workers of the process that takes its jobs.
    expect(await workersCount(workerCritical)).toBe(1);
    expect(await workersCount(telemetry)).toBe(1);
    expect(await workersCount(queueNamed("Worker"))).toBe(0);
    expect(await workersCount(queueNamed("WorkerNotifications"))).toBe(0);

    // And the paging job is the critical worker's to run.
    await Queue.getQueue(workerCritical).add(
      "OnCallDutyPolicyExecutionLog:ExecutePendingExecutions",
      {},
      { jobId: "paging-job" },
    );

    await waitFor("the critical worker to take the paging job", () => {
      return takenByCriticalWorker.includes("paging-job");
    });
  });
});
