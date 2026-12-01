import { beforeEach, describe, expect, jest, test } from "@jest/globals";

interface RegisteredWorker {
  queueName: unknown;
  handler: (job: unknown, token?: string) => Promise<void>;
  options: { concurrency?: number };
}

const registeredWorkers: Array<RegisteredWorker> = [];

jest.mock("Common/Server/Infrastructure/QueueWorker", () => {
  return {
    __esModule: true,
    default: {
      getWorker: jest.fn(
        (
          queueName: unknown,
          handler: (job: unknown, token?: string) => Promise<void>,
          options: { concurrency?: number },
        ): void => {
          registeredWorkers.push({ queueName, handler, options });
        },
      ),
    },
  };
});

const processProbeFromQueue: ReturnType<typeof jest.fn> = jest.fn();
const processProbeBatchFromQueue: ReturnType<typeof jest.fn> = jest.fn();
const processIncomingEmailFromQueue: ReturnType<typeof jest.fn> = jest.fn();
const processSnmpTrapFromQueue: ReturnType<typeof jest.fn> = jest.fn();
const processNetworkDeviceWalkFromQueue: ReturnType<typeof jest.fn> = jest.fn();
jest.mock(
  "../../FeatureSet/Telemetry/Jobs/ProbeIngest/ProcessProbeIngest",
  () => {
    return {
      __esModule: true,
      processProbeFromQueue,
      processProbeBatchFromQueue,
      processIncomingEmailFromQueue,
      processSnmpTrapFromQueue,
      processNetworkDeviceWalkFromQueue,
    };
  },
);

const processSessionReplayFromQueue: ReturnType<typeof jest.fn> = jest.fn();
jest.mock(
  "../../FeatureSet/Telemetry/Services/SessionReplayIngestService",
  () => {
    return {
      __esModule: true,
      default: { processFromQueue: processSessionReplayFromQueue },
    };
  },
);

const processTelemetryMonitorEvaluationFromQueue: ReturnType<typeof jest.fn> =
  jest.fn();
jest.mock(
  "../../FeatureSet/Workers/Jobs/TelemetryMonitor/MonitorTelemetryMonitor",
  () => {
    return {
      __esModule: true,
      processTelemetryMonitorEvaluationFromQueue,
    };
  },
);

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

import "../../FeatureSet/Telemetry/Jobs/TelemetryIngest/ProcessTelemetry";
import { QueueName } from "Common/Server/Infrastructure/Queue";
import {
  MONITOR_INGEST_CONCURRENCY,
  SESSION_REPLAY_WORKER_CONCURRENCY,
  TELEMETRY_CONCURRENCY,
  TELEMETRY_MONITOR_EVALUATION_CONCURRENCY,
} from "../../FeatureSet/Telemetry/Config";
import { TelemetryType } from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";

function findWorker(queueName: QueueName): RegisteredWorker {
  const found: RegisteredWorker | undefined = registeredWorkers.find(
    (entry: RegisteredWorker) => {
      return entry.queueName === queueName;
    },
  );

  if (!found) {
    throw new Error(`Worker not registered for queue ${queueName}`);
  }

  return found;
}

function fakeJob(data: Record<string, unknown>): Record<string, unknown> {
  return {
    id: "job-1",
    data,
    timestamp: Date.now(),
    moveToDelayed: jest.fn(),
  };
}

beforeEach(() => {
  jest.clearAllMocks();
  processProbeFromQueue.mockResolvedValue(undefined);
  processProbeBatchFromQueue.mockResolvedValue(undefined);
  processSessionReplayFromQueue.mockResolvedValue(undefined);
  processTelemetryMonitorEvaluationFromQueue.mockResolvedValue(undefined);
});

describe("ProcessTelemetry dedicated queue workers", () => {
  test("registers four isolated BullMQ workers with independent concurrencies", () => {
    expect(registeredWorkers).toHaveLength(4);

    expect(findWorker(QueueName.Telemetry).options.concurrency).toBe(
      TELEMETRY_CONCURRENCY,
    );
    expect(findWorker(QueueName.MonitorIngest).options.concurrency).toBe(
      MONITOR_INGEST_CONCURRENCY,
    );
    expect(
      findWorker(QueueName.TelemetryMonitorEvaluation).options.concurrency,
    ).toBe(TELEMETRY_MONITOR_EVALUATION_CONCURRENCY);
    expect(findWorker(QueueName.SessionReplay).options.concurrency).toBe(
      SESSION_REPLAY_WORKER_CONCURRENCY,
    );
  });

  test("MonitorIngest worker dispatches probe-response-batch jobs to processProbeBatchFromQueue", async () => {
    const worker: RegisteredWorker = findWorker(QueueName.MonitorIngest);
    const probeIngest: Record<string, unknown> = {
      probeId: "11111111-1111-4111-8111-111111111111",
      jobType: "probe-response-batch",
      probeMonitorResponses: [{ isOnline: true }, { isOnline: false }],
    };

    await worker.handler(
      fakeJob({
        type: TelemetryType.ProbeIngest,
        probeIngest,
      }),
    );

    expect(processProbeBatchFromQueue).toHaveBeenCalledTimes(1);
    expect(processProbeBatchFromQueue).toHaveBeenCalledWith(probeIngest);
    expect(processProbeFromQueue).not.toHaveBeenCalled();
  });

  test("TelemetryMonitorEvaluation worker dispatches monitor evaluation jobs", async () => {
    const worker: RegisteredWorker = findWorker(
      QueueName.TelemetryMonitorEvaluation,
    );

    await worker.handler(
      fakeJob({
        type: TelemetryType.TelemetryMonitorEvaluation,
        telemetryMonitorEvaluation: {
          monitorId: "11111111-1111-4111-8111-111111111111",
          projectId: "22222222-2222-4222-8222-222222222222",
        },
      }),
    );

    expect(processTelemetryMonitorEvaluationFromQueue).toHaveBeenCalledTimes(1);
  });

  test("SessionReplay worker relies on native BullMQ concurrency without in-handler slot parking", async () => {
    const worker: RegisteredWorker = findWorker(QueueName.SessionReplay);
    let inFlight: number = 0;
    let peakInFlight: number = 0;
    const resolvers: Array<() => void> = [];

    processSessionReplayFromQueue.mockImplementation(() => {
      inFlight++;
      peakInFlight = Math.max(peakInFlight, inFlight);
      return new Promise<void>((resolve: () => void) => {
        resolvers.push(() => {
          inFlight--;
          resolve();
        });
      });
    });

    const totalCalls: number = SESSION_REPLAY_WORKER_CONCURRENCY + 5;
    const runs: Array<Promise<void>> = Array.from(
      { length: totalCalls },
      () => {
        return worker.handler(
          fakeJob({
            type: TelemetryType.SessionReplay,
            sessionReplayIngest: {
              projectId: "22222222-2222-4222-8222-222222222222",
            },
          }),
        );
      },
    );

    await Promise.resolve();
    /*
     * No in-handler semaphore parks jobs beyond SESSION_REPLAY_WORKER_CONCURRENCY:
     * BullMQ's own worker concurrency enforces the limit cleanly before dequeuing.
     */
    expect(peakInFlight).toBe(totalCalls);

    for (const resolve of resolvers) {
      resolve();
    }
    await Promise.all(runs);
  });

  test("rolling upgrade compatibility: Telemetry worker still drains legacy in-flight monitor and replay jobs", async () => {
    const telemetryWorker: RegisteredWorker = findWorker(QueueName.Telemetry);

    await telemetryWorker.handler(
      fakeJob({
        type: TelemetryType.ProbeIngest,
        probeIngest: {
          probeId: "11111111-1111-4111-8111-111111111111",
          jobType: "probe-response",
          probeMonitorResponse: { isOnline: true },
        },
      }),
    );

    await telemetryWorker.handler(
      fakeJob({
        type: TelemetryType.TelemetryMonitorEvaluation,
        telemetryMonitorEvaluation: {
          monitorId: "11111111-1111-4111-8111-111111111111",
          projectId: "22222222-2222-4222-8222-222222222222",
        },
      }),
    );

    await telemetryWorker.handler(
      fakeJob({
        type: TelemetryType.SessionReplay,
        sessionReplayIngest: {
          projectId: "22222222-2222-4222-8222-222222222222",
        },
      }),
    );

    expect(processProbeFromQueue).toHaveBeenCalledTimes(1);
    expect(processTelemetryMonitorEvaluationFromQueue).toHaveBeenCalledTimes(1);
    expect(processSessionReplayFromQueue).toHaveBeenCalledTimes(1);
  });
});
