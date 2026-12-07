import TelemetryIngestShedding, {
  getTelemetryIngestRefusalsWrite,
  QueuedBatchesEstimate,
  TelemetryIngestSheddingSettings,
} from "../../../../Server/Utils/Telemetry/TelemetryIngestShedding";
import TelemetryIngestRefusalsFleet, {
  TelemetryIngestRefusalsWrite,
} from "../../../../Server/Utils/Telemetry/TelemetryIngestRefusalsFleet";
import Queue, { QueueName } from "../../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import logger from "../../../../Server/Utils/Logger";
import ProductType from "../../../../Types/MeteredPlan/ProductType";
import { TelemetryIngestRefusalSignal } from "../../../../Types/Telemetry/TelemetryIngestRefusals";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";

/*
 * After each read of the telemetry queue, a process that takes telemetry
 * says what it refuses, for OneUptime Health (#12764): the projects and
 * signals over their limit, and whether everyone's telemetry is refused
 * for Valkey's memory - and, once it refuses nothing, takes it back.
 */

const FLOODING: string = "863451e2-ca8c-4511-9e8b-322596eea195";
const QUIET: string = "5d3b0f1a-0000-4000-8000-000000000071";
const TELEMETRY_WAIT_KEY: string = "bull:Telemetry:wait";
const NOW: number = Date.parse("2026-12-04T10:00:00Z");

const SETTINGS: TelemetryIngestSheddingSettings = {
  projectQueueLimit: 10_000,
  valkeyMemoryLimitPercent: 85,
  sampleSize: 1000,
  refreshIntervalMs: 10_000,
  retryAfterSeconds: 30,
};

function ids(type: string, projectId: string, count: number): Array<string> {
  return Array.from({ length: count }, (_: unknown, index: number): string => {
    return `${type}-${projectId}-17950000000000${index}-0d7c0a6e-1111-4222-8333-${String(
      index,
    ).padStart(12, "0")}`;
  });
}

interface FakeValkey {
  info: Mock<(section: string) => Promise<string>>;
  llen: Mock<(key: string) => Promise<number>>;
  lrange: Mock<
    (key: string, start: number, stop: number) => Promise<Array<string>>
  >;
  zcard: Mock<(key: string) => Promise<number>>;
  zrandmember: Mock<(key: string, count: number) => Promise<Array<string>>>;
}

let valkey: FakeValkey;
let publish: SpyInstance<
  (snapshot: TelemetryIngestRefusalsWrite) => Promise<void>
>;

function queueHolds(data: {
  queued: number;
  sample?: Array<string>;
  usedBytes?: number;
  maxBytes?: number;
}): void {
  const sample: Array<string> = data.sample || [];

  valkey.llen.mockImplementation(async (key: string): Promise<number> => {
    return key === TELEMETRY_WAIT_KEY ? data.queued : 0;
  });
  valkey.lrange.mockImplementation(
    async (
      key: string,
      start: number,
      stop: number,
    ): Promise<Array<string>> => {
      if (key !== TELEMETRY_WAIT_KEY) {
        return [];
      }

      if (start === 0 && stop === -1) {
        return sample;
      }

      return start >= 0
        ? sample.slice(start, stop + 1)
        : sample.slice(Math.max(0, sample.length - Math.abs(start)));
    },
  );
  valkey.zcard.mockResolvedValue(0);
  valkey.zrandmember.mockResolvedValue([]);
  valkey.info.mockResolvedValue(
    `# Memory\r\nused_memory:${data.usedBytes ?? 100}\r\nmaxmemory:${
      data.maxBytes ?? 1000
    }\r\n`,
  );
}

async function readQueue(nowMs: number): Promise<void> {
  TelemetryIngestShedding.getRefusal({
    projectId: QUIET,
    signal: ProductType.Logs,
    nowMs: nowMs,
  });
  await TelemetryIngestShedding.getRunningRefresh();
}

function lastWrite(): TelemetryIngestRefusalsWrite {
  const calls: Array<Array<unknown>> = publish.mock.calls as Array<
    Array<unknown>
  >;

  return calls[calls.length - 1]![0] as TelemetryIngestRefusalsWrite;
}

beforeEach(() => {
  valkey = {
    info: jest.fn(),
    llen: jest.fn(),
    lrange: jest.fn(),
    zcard: jest.fn(),
    zrandmember: jest.fn(),
  };
  queueHolds({ queued: 0 });

  jest
    .spyOn(Redis, "getClient")
    .mockReturnValue(valkey as unknown as ClientType);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  jest.spyOn(Queue, "getQueue").mockImplementation((queueName: QueueName) => {
    return {
      toKey: (type: string): string => {
        return `bull:${queueName}:${type}`;
      },
    } as unknown as ReturnType<typeof Queue.getQueue>;
  });
  jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined;
  });
  jest.spyOn(logger, "info").mockImplementation(() => {
    return undefined;
  });
  publish = jest
    .spyOn(TelemetryIngestRefusalsFleet, "publish")
    .mockResolvedValue(undefined);

  TelemetryIngestShedding.reset(SETTINGS);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("what a process says it refuses, after each read", () => {
  test("the flooding project's signal, with its estimate and the limit", async () => {
    queueHolds({
      queued: 700_000,
      // The quiet project's 4 ids of the sample are too few to refuse it on.
      sample: [...ids("metrics", FLOODING, 996), ...ids("logs", QUIET, 4)],
    });

    await readQueue(NOW);

    expect(publish).toHaveBeenCalledTimes(1);
    expect(lastWrite()).toEqual({
      readAt: NOW,
      projectQueueLimit: 10_000,
      valkeyMemoryLimitPercent: 85,
      isRefusingAll: false,
      usedMemoryInBytes: 100,
      maxMemoryInBytes: 1000,
      isQueueValkeySeparate: false,
      projects: [
        {
          projectId: FLOODING,
          signal: TelemetryIngestRefusalSignal.Metrics,
          estimatedQueuedBatches: 697_200,
        },
      ],
    });
  });

  test("every project's, while Valkey is past its memory line", async () => {
    queueHolds({ queued: 40, usedBytes: 2_800, maxBytes: 3_000 });

    await readQueue(NOW);

    expect(lastWrite()).toMatchObject({
      isRefusingAll: true,
      usedMemoryInBytes: 2_800,
      maxMemoryInBytes: 3_000,
      projects: [],
    });
  });

  test("nothing, once the workers caught up: the fleet takes back what it wrote", async () => {
    queueHolds({
      queued: 700_000,
      sample: ids("metrics", FLOODING, 1000),
    });
    await readQueue(NOW);
    expect(lastWrite().projects).toHaveLength(1);

    queueHolds({ queued: 40 });
    await readQueue(NOW + 10_000);

    expect(publish).toHaveBeenCalledTimes(2);
    expect(lastWrite()).toMatchObject({
      isRefusingAll: false,
      projects: [],
    });
  });

  test("a read that fails says nothing new: what was said lasts its minute", async () => {
    valkey.llen.mockRejectedValue(new Error("Connection is closed."));
    jest.spyOn(logger, "warn").mockImplementation(() => {
      return undefined;
    });

    await readQueue(NOW);

    expect(publish).not.toHaveBeenCalled();
  });
});

describe("the snapshot of a read", () => {
  test("no maxmemory is no memory line to measure, and a session replay flood names its signal", () => {
    const estimate: QueuedBatchesEstimate = {
      projectId: FLOODING,
      signal: ProductType.SessionReplay,
      sampleHits: 900,
      estimatedQueuedBatches: 22_500,
    };

    expect(
      getTelemetryIngestRefusalsWrite({
        state: {
          refusedProjects: new Map([["key", estimate]]),
          isValkeyOverMemoryLimit: false,
          readAtMs: NOW,
        },
        settings: SETTINGS,
        memory: { used_memory: "35000000000", maxmemory: "0" },
        isQueueValkeySeparate: true,
      }),
    ).toEqual({
      readAt: NOW,
      projectQueueLimit: 10_000,
      valkeyMemoryLimitPercent: 85,
      isRefusingAll: false,
      usedMemoryInBytes: 35_000_000_000,
      maxMemoryInBytes: null,
      isQueueValkeySeparate: true,
      projects: [
        {
          projectId: FLOODING,
          signal: TelemetryIngestRefusalSignal.SessionReplay,
          estimatedQueuedBatches: 22_500,
        },
      ],
    });
  });
});
