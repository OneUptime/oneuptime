import TelemetryIngestBacklog, {
  INGEST_QUEUES_READ_BY_CHECKS,
} from "../../../../Server/Utils/Telemetry/TelemetryIngestBacklog";
import Queue, {
  QueueJob,
  QueueName,
} from "../../../../Server/Infrastructure/Queue";
import Redis from "../../../../Server/Infrastructure/Redis";
import { OPEN_GAP_MAX_TRUST_MS } from "../../../../Utils/Telemetry/ReceivingGaps";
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
 * Issue #2825: how far behind OneUptime is in storing what it has received -
 * when the oldest batch still unstored arrived: the oldest of each ingest
 * queue's waiting lines' heads and the job it has been running longest.
 */

const NOW_MS: number = 1_791_600_000_000;
const NOW: Date = new Date(NOW_MS);

function job(data: {
  timestamp?: unknown;
  attemptsMade?: number;
  processedOn?: number;
}): QueueJob {
  return {
    timestamp: data.timestamp,
    attemptsMade: data.attemptsMade ?? 0,
    processedOn: data.processedOn,
  } as unknown as QueueJob;
}

type Line = "wait" | "prioritized" | "active";

let getJobs: Mock<
  (
    queueName: QueueName,
    types: Array<string>,
    start: number,
    end: number,
    asc: boolean,
  ) => Promise<Array<QueueJob>>
>;
let getQueue: SpyInstance<typeof Queue.getQueue>;
let lines: Partial<Record<QueueName, Partial<Record<Line, QueueJob>>>>;

beforeEach(() => {
  lines = {};
  getJobs = jest.fn(async (queueName: QueueName, types: Array<string>) => {
    const head: QueueJob | undefined = lines[queueName]?.[types[0] as Line];
    return head ? [head] : [];
  });
  getQueue = jest
    .spyOn(Queue, "getQueue")
    .mockImplementation((queueName: QueueName) => {
      return {
        getJobs: (
          types: Array<string>,
          start: number,
          end: number,
          asc: boolean,
        ) => {
          return getJobs(queueName, types, start, end, asc);
        },
      } as unknown as ReturnType<typeof Queue.getQueue>;
    });
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("TelemetryIngestBacklog.getOldestWaitingSince", () => {
  test("reads the oldest job of each waiting line, and the job running longest, of both ingest queues", async () => {
    lines[QueueName.Telemetry] = {
      wait: job({ timestamp: 1_791_588_000_000 }),
    };

    expect(await TelemetryIngestBacklog.getOldestWaitingSince(NOW)).toEqual(
      new Date(1_791_588_000_000),
    );

    expect(INGEST_QUEUES_READ_BY_CHECKS).toEqual([
      QueueName.Telemetry,
      QueueName.MonitorIngest,
    ]);
    for (const queueName of INGEST_QUEUES_READ_BY_CHECKS) {
      expect(getQueue).toHaveBeenCalledWith(queueName);
      for (const line of ["wait", "prioritized", "active"]) {
        expect(getJobs).toHaveBeenCalledWith(queueName, [line], 0, 0, true);
      }
    }
    expect(getJobs).toHaveBeenCalledTimes(6);
  });

  test("nothing waiting or running means nothing behind", async () => {
    expect(await TelemetryIngestBacklog.getOldestWaitingSince(NOW)).toBeNull();
  });

  test("bulk telemetry waiting behind current work is how far behind the queue is", async () => {
    lines[QueueName.Telemetry] = {
      wait: job({ timestamp: 1_791_588_600_000 }),
      prioritized: job({ timestamp: 1_791_588_000_000 }),
    };

    expect(await TelemetryIngestBacklog.getOldestWaitingSince(NOW)).toEqual(
      new Date(1_791_588_000_000),
    );
  });

  /*
   * 2026-11-27: ClickHouse refused inserts, jobs failed and were retried,
   * and a retry goes to the end of its line - so the head of the line was
   * often a retry. The guard took a retried head for "cannot be told", read
   * an eleven-minute backlog as none, and Host monitors found every host
   * whose batches were still queued silent (dozens of incidents).
   */
  test("a retried head counts, at the time its batch first arrived", async () => {
    lines[QueueName.Telemetry] = {
      wait: job({ timestamp: 1_791_588_600_000 }),
      prioritized: job({ timestamp: 1_791_588_000_000, attemptsMade: 1 }),
    };

    expect(await TelemetryIngestBacklog.getOldestWaitingSince(NOW)).toEqual(
      new Date(1_791_588_000_000),
    );
  });

  test("both heads retries: the older of their batches", async () => {
    lines[QueueName.Telemetry] = {
      wait: job({ timestamp: 1_791_588_600_000, attemptsMade: 2 }),
      prioritized: job({ timestamp: 1_791_588_000_000, attemptsMade: 1 }),
    };

    expect(await TelemetryIngestBacklog.getOldestWaitingSince(NOW)).toEqual(
      new Date(1_791_588_000_000),
    );
  });

  test("a running job's batch is unstored until it finishes - a job whose rows are held while ClickHouse refuses them keeps the queue behind", async () => {
    lines[QueueName.Telemetry] = {
      // Taken off the queue twenty minutes ago and still held.
      active: job({
        timestamp: NOW_MS - 21 * 60_000,
        processedOn: NOW_MS - 20 * 60_000,
      }),
      prioritized: job({ timestamp: NOW_MS - 30_000 }),
    };

    expect(await TelemetryIngestBacklog.getOldestWaitingSince(NOW)).toEqual(
      new Date(NOW_MS - 21 * 60_000),
    );
  });

  test("a job running longer than an hour is taken for stuck, not for a backlog", async () => {
    lines[QueueName.Telemetry] = {
      active: job({
        timestamp: NOW_MS - 3 * 60 * 60_000,
        processedOn: NOW_MS - OPEN_GAP_MAX_TRUST_MS - 1,
      }),
      prioritized: job({ timestamp: NOW_MS - 30_000 }),
    };

    expect(await TelemetryIngestBacklog.getOldestWaitingSince(NOW)).toEqual(
      new Date(NOW_MS - 30_000),
    );
  });

  test("monitoring work waiting in its own queue counts too: incoming requests, server reports, probe results", async () => {
    lines[QueueName.Telemetry] = {
      prioritized: job({ timestamp: NOW_MS - 30_000 }),
    };
    lines[QueueName.MonitorIngest] = {
      wait: job({ timestamp: NOW_MS - 8 * 60_000 }),
    };

    expect(await TelemetryIngestBacklog.getOldestWaitingSince(NOW)).toEqual(
      new Date(NOW_MS - 8 * 60_000),
    );
  });

  test("without a queue connection it says nothing and asks nothing", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    expect(await TelemetryIngestBacklog.getOldestWaitingSince(NOW)).toBeNull();
    expect(getQueue).not.toHaveBeenCalled();
  });
});

describe("TelemetryIngestBacklog.getAddedAt", () => {
  test("a waiting job is as old as when it was added", () => {
    expect(
      TelemetryIngestBacklog.getAddedAt(job({ timestamp: 1_791_588_000_000 })),
    ).toEqual(new Date(1_791_588_000_000));
    expect(
      TelemetryIngestBacklog.getAddedAt(job({ timestamp: "1791588000000" })),
    ).toEqual(new Date(1_791_588_000_000));
  });

  test("a retried job is as old as when it was first added: its batch has waited that long", () => {
    expect(
      TelemetryIngestBacklog.getAddedAt(
        job({ timestamp: 1_791_588_000_000, attemptsMade: 1 }),
      ),
    ).toEqual(new Date(1_791_588_000_000));
  });

  test("the oldest of several times is the earliest, and null times say nothing", () => {
    expect(
      TelemetryIngestBacklog.getOldest([
        new Date(1_791_588_600_000),
        null,
        new Date(1_791_588_000_000),
      ]),
    ).toEqual(new Date(1_791_588_000_000));
    expect(TelemetryIngestBacklog.getOldest([null, null])).toBeNull();
    expect(TelemetryIngestBacklog.getOldest([])).toBeNull();
  });

  test("no job, or one without a usable time, says nothing", () => {
    expect(TelemetryIngestBacklog.getAddedAt(undefined)).toBeNull();
    expect(TelemetryIngestBacklog.getAddedAt(null)).toBeNull();
    expect(TelemetryIngestBacklog.getAddedAt(job({}))).toBeNull();
    expect(
      TelemetryIngestBacklog.getAddedAt(job({ timestamp: "soon" })),
    ).toBeNull();
    expect(TelemetryIngestBacklog.getAddedAt(job({ timestamp: 0 }))).toBeNull();
  });
});

describe("TelemetryIngestBacklog.getRunningJobAddedAt", () => {
  test("a running job is as old as when it was added, while it has run for at most an hour", () => {
    expect(
      TelemetryIngestBacklog.getRunningJobAddedAt(
        job({
          timestamp: NOW_MS - 50 * 60_000,
          processedOn: NOW_MS - OPEN_GAP_MAX_TRUST_MS,
        }),
        NOW_MS,
      ),
    ).toEqual(new Date(NOW_MS - 50 * 60_000));
  });

  test("one running for longer is stuck, and says nothing", () => {
    expect(
      TelemetryIngestBacklog.getRunningJobAddedAt(
        job({
          timestamp: NOW_MS - 50 * 60_000,
          processedOn: NOW_MS - OPEN_GAP_MAX_TRUST_MS - 1,
        }),
        NOW_MS,
      ),
    ).toBeNull();
  });

  test("one that does not say when it started counts as added", () => {
    expect(
      TelemetryIngestBacklog.getRunningJobAddedAt(
        job({ timestamp: NOW_MS - 60_000 }),
        NOW_MS,
      ),
    ).toEqual(new Date(NOW_MS - 60_000));
    expect(
      TelemetryIngestBacklog.getRunningJobAddedAt(undefined, NOW_MS),
    ).toBeNull();
  });
});
