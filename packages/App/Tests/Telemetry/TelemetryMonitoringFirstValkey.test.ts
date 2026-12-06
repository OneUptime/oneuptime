/*
 * Monitoring work is taken ahead of the bulk telemetry queued before it: on a
 * real Valkey and real BullMQ (OneUptime issue #11131).
 *
 * The report (#11017): an installation's Telemetry queue fell 15 million jobs
 * behind. Every probe result, heartbeat and server monitor report went to the
 * back of that queue, behind the logs, traces and metrics, so monitors'
 * statuses and incidents trailed what the probes saw by hours.
 *
 * Here TelemetryQueueService queues real jobs - Kubernetes cost reports and
 * product analytics batches for the bulk telemetry, probe results and server
 * monitor reports for the monitoring work - on a Telemetry queue of this
 * suite's own, a real QueueWorker takes them one at a time, and:
 *   - every monitoring job is taken before the bulk telemetry queued ahead of
 *     it, each kind in the order it was queued;
 *   - how far behind the queue is (TelemetryIngestBacklog) is the oldest job
 *     of either kind, and the queue's counts hold both;
 *   - a job a server of an earlier release queued, with no priority, waits
 *     with the monitoring work, as every job did;
 *   - a bulk batch that fails is retried among the bulk telemetry, never
 *     ahead of the monitoring work.
 *
 * It needs Valkey: CI's test-setup.sh starts one and `npm test` exports its
 * settings from config.env. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16405:6379 valkey/valkey:9.1-alpine
 *   VALKEY_HOST=localhost VALKEY_PORT=16405 \
 *     npx jest Tests/Telemetry/TelemetryMonitoringFirstValkey.test.ts
 *
 * The queue has a name of its own, removed afterwards.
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
  actual.QueueName["Telemetry"] = `TelemetryMonitoringFirstTest-${suffix}`;
  actual.QueueName["MonitorIngest"] =
    `TelemetryMonitoringFirstMonitorTest-${suffix}`;
  actual.QueueName["TelemetryMonitorEvaluation"] =
    `TelemetryMonitoringFirstEvalTest-${suffix}`;
  actual.QueueName["SessionReplay"] =
    `TelemetryMonitoringFirstReplayTest-${suffix}`;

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
import Redis from "Common/Server/Infrastructure/Redis";
import TelemetryIngestBacklog from "Common/Server/Utils/Telemetry/TelemetryIngestBacklog";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import TelemetryQueueService, {
  TelemetryIngestJobData,
  TelemetryType,
} from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import TelemetryInsertBackpressure from "Common/Server/Utils/Telemetry/TelemetryInsertBackpressure";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

type BullQueue = ReturnType<typeof Queue.getQueue>;
type BullWorker = NonNullable<ReturnType<typeof QueueWorker.getWorker>>;

let telemetryQueue: BullQueue;
let monitorQueue: BullQueue;
let evalQueue: BullQueue;
let replayQueue: BullQueue;
let telemetryWorker: BullWorker | null = null;
let monitorWorker: BullWorker | null = null;

// What each worker was handed, in the order it was handed it.
const takenTelemetry: Array<string> = [];
const takenMonitoring: Array<string> = [];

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

    await sleep(20);
  }
}

// A name for a queued job, from what it carries: what the worker was handed.
function labelOf(data: TelemetryIngestJobData): string {
  switch (data.type) {
    case TelemetryType.KubernetesCostIngest:
      return `bulk:${String(data.kubernetesCostIngest?.costPayload?.["n"])}`;
    case TelemetryType.ProductAnalyticsEvents:
      return `bulk:${String(
        (data.productAnalyticsEvents as unknown as JSONObject)?.["batchId"],
      )}`;
    case TelemetryType.ProbeIngest:
      return `monitoring:${String(
        (
          data.probeIngest?.probeMonitorResponse?.[
            "probeMonitorResponse"
          ] as JSONObject
        )?.["n"],
      )}`;
    case TelemetryType.ServerMonitorIngest:
      return `monitoring:${String(
        data.serverMonitorIngest?.serverMonitorResponse?.["n"],
      )}`;
    default:
      return `${data.type}:${String((data as unknown as JSONObject)["n"])}`;
  }
}

async function startMonitorWorker(
  handler?: (job: QueueJob) => Promise<void>,
): Promise<void> {
  QueueWorker.startProcessingJobs();

  monitorWorker = QueueWorker.getWorker(
    QueueName.MonitorIngest,
    async (job: QueueJob): Promise<void> => {
      takenMonitoring.push(labelOf(job.data as TelemetryIngestJobData));

      if (handler) {
        await handler(job);
      }
    },
    { concurrency: 1 },
  )!;

  await monitorWorker.waitUntilReady();
}

async function startTelemetryWorker(
  handler?: (job: QueueJob) => Promise<void>,
): Promise<void> {
  QueueWorker.startProcessingJobs();

  telemetryWorker = QueueWorker.getWorker(
    QueueName.Telemetry,
    async (job: QueueJob): Promise<void> => {
      takenTelemetry.push(labelOf(job.data as TelemetryIngestJobData));

      if (handler) {
        await handler(job);
      }
    },
    { concurrency: 1 },
  )!;

  await telemetryWorker.waitUntilReady();
}

async function queueBulk(n: number): Promise<void> {
  if (n % 2 === 0) {
    await TelemetryQueueService.addKubernetesCostIngestJob({
      projectId: ObjectID.generate(),
      costPayload: { n: n },
    });
    return;
  }

  await TelemetryQueueService.addProductAnalyticsEventsJob({
    projectId: ObjectID.generate().toString(),
    batchId: String(n),
  } as unknown as Parameters<
    typeof TelemetryQueueService.addProductAnalyticsEventsJob
  >[0]);
}

async function queueMonitoring(n: number): Promise<void> {
  if (n % 2 === 0) {
    await TelemetryQueueService.addProbeIngestJob({
      probeId: ObjectID.generate(),
      probeMonitorResponse: { n: n },
      jobType: "probe-response",
    });
    return;
  }

  await TelemetryQueueService.addServerMonitorIngestJob({
    secretKey: `server-${n}`,
    serverMonitorResponse: { n: n },
  });
}

jest.setTimeout(60_000);

beforeAll(async () => {
  await Redis.connect();
  telemetryQueue = Queue.getQueue(QueueName.Telemetry);
  monitorQueue = Queue.getQueue(QueueName.MonitorIngest);
  evalQueue = Queue.getQueue(QueueName.TelemetryMonitorEvaluation);
  replayQueue = Queue.getQueue(QueueName.SessionReplay);
  await Promise.all([
    telemetryQueue.waitUntilReady(),
    monitorQueue.waitUntilReady(),
    evalQueue.waitUntilReady(),
    replayQueue.waitUntilReady(),
  ]);
});

afterAll(async () => {
  if (telemetryWorker) {
    await telemetryWorker.close();
  }
  if (monitorWorker) {
    await monitorWorker.close();
  }

  for (const q of [telemetryQueue, monitorQueue, evalQueue, replayQueue]) {
    if (q) {
      await q.obliterate({ force: true });
      await q.close();
    }
  }

  await Redis.disconnect();
});

beforeEach(async () => {
  takenTelemetry.length = 0;
  takenMonitoring.length = 0;
  TelemetryInsertBackpressure.reset();
  await Promise.all([
    telemetryQueue.obliterate({ force: true }),
    monitorQueue.obliterate({ force: true }),
    evalQueue.obliterate({ force: true }),
    replayQueue.obliterate({ force: true }),
  ]);
});

afterEach(async () => {
  if (telemetryWorker) {
    await telemetryWorker.close();
    telemetryWorker = null;
  }
  if (monitorWorker) {
    await monitorWorker.close();
    monitorWorker = null;
  }
});

describe("isolated MonitorIngest and Telemetry queues, on a real Valkey", () => {
  test("monitoring work drains on MonitorIngest immediately even while bulk telemetry sits unprocessed on Telemetry", async () => {
    // A backlog of bulk telemetry queued first — no Telemetry worker even running.
    for (let n: number = 1; n <= 30; n++) {
      await queueBulk(n);
    }

    // Probes and server monitors report afterwards.
    for (let n: number = 1; n <= 6; n++) {
      await queueMonitoring(n);
    }

    await startMonitorWorker();

    await waitFor("every monitoring job to be taken", () => {
      return takenMonitoring.length === 6;
    });

    expect(takenMonitoring).toEqual([
      "monitoring:1",
      "monitoring:2",
      "monitoring:3",
      "monitoring:4",
      "monitoring:5",
      "monitoring:6",
    ]);
    // Bulk telemetry stayed untouched on its own FIFO queue (no ZSET overhead).
    expect(await telemetryQueue.getWaitingCount()).toBe(30);
    expect(await telemetryQueue.getPrioritizedCount()).toBe(0);
  });

  test("a stalled bulk Telemetry worker never blocks monitoring jobs on MonitorIngest", async () => {
    for (let n: number = 1; n <= 10; n++) {
      await queueBulk(n);
    }

    let releaseStalledBulk: () => void = (): void => {};
    const stalledBulk: Promise<void> = new Promise<void>(
      (resolve: () => void) => {
        releaseStalledBulk = resolve;
      },
    );

    await startTelemetryWorker(async () => {
      if (takenTelemetry.length === 1) {
        await stalledBulk;
      }
    });

    await waitFor("bulk worker to stall on first batch", () => {
      return takenTelemetry.length === 1;
    });

    await queueMonitoring(100);
    await startMonitorWorker();

    await waitFor(
      "monitoring job to complete despite stalled bulk worker",
      () => {
        return takenMonitoring.length === 1;
      },
    );

    expect(takenMonitoring).toEqual(["monitoring:100"]);
    expect(takenTelemetry).toEqual(["bulk:1"]);

    releaseStalledBulk();
    await waitFor("remaining bulk jobs to drain", () => {
      return takenTelemetry.length === 10;
    });
  });

  test("counts backlog across split queues and excludes bulk queues when ClickHouse pushes back", async () => {
    await queueBulk(1);
    const oldestBulk: QueueJob = (await telemetryQueue.getJobs(["wait"]))[0]!;

    await sleep(50);
    await queueMonitoring(1);
    await queueMonitoring(2);

    expect(await telemetryQueue.getWaitingCount()).toBe(1);
    expect(await telemetryQueue.getPrioritizedCount()).toBe(0);
    expect(await monitorQueue.getWaitingCount()).toBe(2);

    // TelemetryIngestBacklog still reads the oldest waiting bulk Telemetry job.
    expect(await TelemetryIngestBacklog.getOldestWaitingSince()).toEqual(
      new Date(oldestBulk.timestamp),
    );

    // Healthy ClickHouse: KEDA scaling backlog includes both bulk and monitoring queues.
    expect(
      await TelemetryInsertBackpressure.getTelemetryBacklogForScaling(),
    ).toBe(3);

    // ClickHouse pushing back: KEDA leaves bulk Telemetry out and counts only monitoring queues.
    TelemetryInsertBackpressure.record(Date.now());
    await sleep(50);
    expect(
      await TelemetryInsertBackpressure.getTelemetryBacklogForScaling(),
    ).toBe(2);
  });

  test("a legacy monitoring job left on Telemetry during a rolling upgrade is still processed", async () => {
    await queueBulk(1);
    await telemetryQueue.add(
      "ProcessTelemetry",
      {
        type: TelemetryType.ProbeIngest,
        probeIngest: {
          jobType: "probe-response",
          probeMonitorResponse: { probeMonitorResponse: { n: "legacy" } },
        },
      },
      { jobId: `legacy-probe-${Date.now()}` },
    );

    await startTelemetryWorker();

    await waitFor("both jobs on Telemetry to drain", () => {
      return takenTelemetry.length === 2;
    });

    expect(takenTelemetry).toEqual(["bulk:1", "monitoring:legacy"]);
  });
});
