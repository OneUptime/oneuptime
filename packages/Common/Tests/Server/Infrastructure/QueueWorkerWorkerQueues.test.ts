import { afterEach, describe, expect, test } from "@jest/globals";
import { QueueJob, QueueName } from "../../../Server/Infrastructure/Queue";
import WorkerQueues from "../../../Server/Infrastructure/WorkerQueues";
import {
  CRITICAL_WORKER_APP_ROLE,
  CRITICAL_WORKER_QUEUES,
} from "../../../Types/Queue/WorkerQueues";

/*
 * A PROCESS BUILDS WORKERS FOR THE QUEUES IT TAKES JOBS FROM ALONE
 * (WORKER_QUEUES, #12914).
 *
 * Every process that ran queue workers took jobs from every queue, so a
 * telemetry flood slowed paging in the same processes. QueueWorker now
 * builds no worker for a queue WORKER_QUEUES leaves out - or, on a critical
 * worker (APP_ROLE=critical-worker), for a queue that is not a critical
 * one - so BullMQ counts none of that process's among the queue's workers.
 * With nothing set, every queue gets its worker, as before.
 */

interface MockWorker {
  queueName: string;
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
        run: jest.fn().mockImplementation(() => {
          return new Promise<void>(() => {});
        }),
        emit: jest.fn(),
        on: jest.fn(),
        close: jest.fn().mockResolvedValue(undefined),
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

const mockRegisterHandler: jest.Mock = jest.fn();

jest.mock("../../../Server/Utils/GracefulShutdown", () => {
  return {
    __esModule: true,
    default: {
      registerHandler: (...args: Array<unknown>): void => {
        mockRegisterHandler(...args);
      },
    },
    ShutdownPriority: { Workers: 1, DataStores: 2 },
  };
});

type QueueWorkerClass =
  typeof import("../../../Server/Infrastructure/QueueWorker").default;

const ENV_KEYS: ReadonlyArray<string> = ["WORKER_QUEUES", "APP_ROLE"];
const savedEnv: Record<string, string | undefined> = {};

for (const key of ENV_KEYS) {
  savedEnv[key] = process.env[key];
}

/*
 * A fresh QueueWorker in a process started with these settings: the
 * setting is read once a process, so each test starts its own.
 */
function processWith(env: {
  WORKER_QUEUES?: string;
  APP_ROLE?: string;
}): QueueWorkerClass {
  for (const key of ENV_KEYS) {
    const value: string | undefined = (env as Record<string, string>)[key];

    if (value === undefined) {
      delete process.env[key];
    } else {
      process.env[key] = value;
    }
  }

  let queueWorker: QueueWorkerClass | null = null;

  jest.isolateModules(() => {
    queueWorker = (
      jest.requireActual("../../../Server/Infrastructure/QueueWorker") as {
        default: QueueWorkerClass;
      }
    ).default;
  });

  return queueWorker!;
}

const noJob: (job: QueueJob) => Promise<void> = async (): Promise<void> => {};

// Builds a worker for every queue, as the feature sets and ProcessTelemetry do.
function buildEveryWorker(queueWorker: QueueWorkerClass): Array<string> {
  const built: Array<string> = [];

  for (const queueName of Object.values(QueueName)) {
    if (queueWorker.getWorker(queueName, noJob, { concurrency: 1 })) {
      built.push(queueName);
    }
  }

  return built;
}

afterEach(() => {
  mockWorkers.length = 0;
  mockRegisterHandler.mockClear();

  for (const key of ENV_KEYS) {
    if (savedEnv[key] === undefined) {
      delete process.env[key];
    } else {
      process.env[key] = savedEnv[key];
    }
  }

  WorkerQueues.reset();
});

describe("QueueWorker.getWorker and WORKER_QUEUES", () => {
  test("with no setting, every queue gets its worker, as before", () => {
    const queueWorker: QueueWorkerClass = processWith({});

    expect(buildEveryWorker(queueWorker)).toEqual(Object.values(QueueName));
    expect(
      mockWorkers.map((worker: MockWorker): string => {
        return worker.queueName;
      }),
    ).toEqual(Object.values(QueueName));
    expect(queueWorker.getQueuesWorkedHere().sort()).toEqual(
      [...Object.values(QueueName)].sort(),
    );
  });

  test("WORKER_QUEUES=Telemetry builds no WorkerCritical worker, nor any other but Telemetry's", () => {
    const queueWorker: QueueWorkerClass = processWith({
      WORKER_QUEUES: "Telemetry",
    });

    expect(
      queueWorker.getWorker(QueueName.WorkerCritical, noJob, {
        concurrency: 1,
      }),
    ).toBeNull();

    expect(buildEveryWorker(queueWorker)).toEqual([QueueName.Telemetry]);

    // No BullMQ worker - no connection BullMQ would count - for the rest.
    expect(
      mockWorkers.map((worker: MockWorker): string => {
        return worker.queueName;
      }),
    ).toEqual([QueueName.Telemetry]);
    expect(queueWorker.getQueuesWorkedHere()).toEqual([QueueName.Telemetry]);

    // Nothing to close at shutdown for the queues it leaves out.
    expect(
      mockRegisterHandler.mock.calls.map((call: Array<unknown>): unknown => {
        return call[0];
      }),
    ).toEqual([`QueueWorker:${QueueName.Telemetry}`]);
  });

  test("a critical worker builds the critical queues' workers alone", () => {
    const queueWorker: QueueWorkerClass = processWith({
      APP_ROLE: CRITICAL_WORKER_APP_ROLE,
    });

    expect(buildEveryWorker(queueWorker).sort()).toEqual(
      [...CRITICAL_WORKER_QUEUES].sort(),
    );
  });

  test('the workers beside critical workers ("-critical") build every other queue\'s', () => {
    const queueWorker: QueueWorkerClass = processWith({
      APP_ROLE: "worker",
      WORKER_QUEUES: "-critical",
    });

    const built: Array<string> = buildEveryWorker(queueWorker);

    expect(built).toContain(QueueName.WorkerNotifications);
    expect(built).toContain(QueueName.Telemetry);

    for (const queue of CRITICAL_WORKER_QUEUES) {
      expect(built).not.toContain(queue);
    }

    expect(built).toHaveLength(
      Object.values(QueueName).length - CRITICAL_WORKER_QUEUES.length,
    );
  });
});

describe("WorkerQueues", () => {
  test("every critical queue is a queue the server has", () => {
    for (const queue of CRITICAL_WORKER_QUEUES) {
      expect(Object.values(QueueName)).toContain(queue);
    }
  });

  test("says which queues a process leaves to others as it starts, and nothing when it takes them all", () => {
    expect(WorkerQueues.getStartupWords(WorkerQueues.read({}))).toEqual({
      info: null,
      warning: null,
    });

    const critical: { info: string | null; warning: string | null } =
      WorkerQueues.getStartupWords(
        WorkerQueues.read({ APP_ROLE: CRITICAL_WORKER_APP_ROLE }),
      );

    expect(critical.info).toContain(
      "This process takes jobs from these queues alone: WorkerCritical, MonitorIngest, TelemetryMonitorEvaluation, RecordCreatedFollowUp.",
    );
    expect(critical.info).toContain("Telemetry");
    expect(critical.warning).toBeNull();
  });

  test("names what WORKER_QUEUES has that is no queue, and the queues it could name", () => {
    const words: { info: string | null; warning: string | null } =
      WorkerQueues.getStartupWords(
        WorkerQueues.read({ WORKER_QUEUES: "Telemetry,Telemtry" }),
      );

    expect(words.warning).toContain("Telemtry");
    expect(words.warning).toContain("WorkerCritical");
    expect(words.info).toContain(
      "This process takes jobs from these queues alone: Telemetry.",
    );
  });

  test("the critical queues this install leaves to critical workers, from the process's settings", () => {
    expect(WorkerQueues.getCriticalWorkerQueues({})).toEqual([]);
    expect(
      WorkerQueues.getCriticalWorkerQueues({ WORKER_QUEUES: "-critical" }),
    ).toEqual([...CRITICAL_WORKER_QUEUES]);
    expect(
      WorkerQueues.getCriticalWorkerQueues({
        APP_ROLE: CRITICAL_WORKER_APP_ROLE,
      }),
    ).toEqual([...CRITICAL_WORKER_QUEUES]);
  });
});
