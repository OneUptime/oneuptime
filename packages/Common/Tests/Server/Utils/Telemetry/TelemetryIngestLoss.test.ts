import TelemetryIngestLoss, {
  FLUSH_INTERVAL_MS,
  TelemetryIngestLossReason,
} from "../../../../Server/Utils/Telemetry/TelemetryIngestLoss";
import ReceivingCoverage from "../../../../Server/Utils/Telemetry/ReceivingCoverage";
import AppMetrics from "../../../../Server/Utils/Telemetry/AppMetrics";
import logger from "../../../../Server/Utils/Logger";
import { IngestLossCounts } from "../../../../Server/Services/InstanceIngestLossPeriodService";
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
 * Telemetry OneUptime answered 2xx and then could not store (2026-11-27) is
 * recorded, so silence-based checks do not hold it against the resources it
 * came from. Losses come in floods; the recorder writes them as one stretch
 * at most every FLUSH_INTERVAL_MS.
 */

jest.mock("../../../../Server/Utils/Logger", () => {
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

let written: Array<Date>;
let writtenCounts: Array<IngestLossCounts | undefined>;
let writeLoss: Mock<
  (
    earliestReceivedAt: Date,
    counts?: IngestLossCounts | undefined,
  ) => Promise<unknown>
>;
let clearCache: SpyInstance<typeof ReceivingCoverage.clearCache>;
let rejected: { add: Mock<(value: number, attributes: unknown) => void> };
const originalWriteLoss: typeof TelemetryIngestLoss.writeLoss =
  TelemetryIngestLoss.writeLoss;

beforeEach(() => {
  TelemetryIngestLoss.reset();
  written = [];
  writtenCounts = [];
  writeLoss = jest.fn(
    async (earliestReceivedAt: Date, counts?: IngestLossCounts | undefined) => {
      written.push(earliestReceivedAt);
      writtenCounts.push(counts);
    },
  );
  TelemetryIngestLoss.writeLoss = writeLoss;
  clearCache = jest
    .spyOn(ReceivingCoverage, "clearCache")
    .mockImplementation(() => {});
  rejected = { add: jest.fn() };
  jest
    .spyOn(AppMetrics, "getIngestRejectedCounter")
    .mockReturnValue(
      rejected as unknown as ReturnType<
        typeof AppMetrics.getIngestRejectedCounter
      >,
    );
});

afterEach(() => {
  TelemetryIngestLoss.reset();
  TelemetryIngestLoss.writeLoss = originalWriteLoss;
  jest.restoreAllMocks();
});

describe("TelemetryIngestLoss", () => {
  test("a flood of losses is gathered into one stretch from the earliest arrival", async () => {
    const now: number = Date.now();

    TelemetryIngestLoss.record({
      receivedAt: new Date(now - 5 * 60_000),
      reason: TelemetryIngestLossReason.StorageRefused,
    });
    TelemetryIngestLoss.record({
      receivedAt: new Date(now - 20 * 60_000),
      reason: TelemetryIngestLossReason.StorageRefused,
    });
    TelemetryIngestLoss.record({
      receivedAt: new Date(now - 10 * 60_000),
      reason: TelemetryIngestLossReason.BodyExpired,
    });

    expect(TelemetryIngestLoss.getPending()).toEqual({
      earliestReceivedAt: new Date(now - 20 * 60_000),
      lostBatches: 3,
    });
    expect(writeLoss).not.toHaveBeenCalled();

    await TelemetryIngestLoss.flush();

    expect(written).toEqual([new Date(now - 20 * 60_000)]);
    expect(TelemetryIngestLoss.getPending()).toBeNull();
  });

  test("once written, this process's own checks see the loss at once", async () => {
    TelemetryIngestLoss.record({
      receivedAt: new Date(Date.now() - 60_000),
      reason: TelemetryIngestLossReason.StorageRefused,
    });

    await TelemetryIngestLoss.flush();

    expect(clearCache).toHaveBeenCalledTimes(1);
  });

  test("a write that fails keeps its losses for the next one, with what came meanwhile", async () => {
    const now: number = Date.now();
    writeLoss.mockRejectedValueOnce(new Error("Postgres unreachable"));

    TelemetryIngestLoss.record({
      receivedAt: new Date(now - 30 * 60_000),
      reason: TelemetryIngestLossReason.StorageRefused,
    });
    await TelemetryIngestLoss.flush();

    expect(written).toEqual([]);
    expect(TelemetryIngestLoss.getPending()).toEqual({
      earliestReceivedAt: new Date(now - 30 * 60_000),
      lostBatches: 1,
    });

    TelemetryIngestLoss.record({
      receivedAt: new Date(now - 2 * 60_000),
      reason: TelemetryIngestLossReason.BodyExpired,
    });
    await TelemetryIngestLoss.flush();

    expect(written).toEqual([new Date(now - 30 * 60_000)]);
    expect(TelemetryIngestLoss.getPending()).toBeNull();
  });

  test("nothing gathered writes nothing", async () => {
    await TelemetryIngestLoss.flush();

    expect(writeLoss).not.toHaveBeenCalled();
  });

  test("a storage refusal is counted as a rejected batch; an expired body is counted where it is read", () => {
    TelemetryIngestLoss.record({
      receivedAt: new Date(),
      reason: TelemetryIngestLossReason.StorageRefused,
    });
    TelemetryIngestLoss.record({
      receivedAt: new Date(),
      reason: TelemetryIngestLossReason.BodyExpired,
    });

    expect(rejected.add).toHaveBeenCalledTimes(1);
    expect(rejected.add).toHaveBeenCalledWith(1, {
      "telemetry.signal": "unknown",
      "telemetry.surface": "fan-in",
      reason: "storage_refused",
    });
  });

  test("a queue that lost what it held is counted once, on the queue: how many batches it held is not known (#11820)", () => {
    TelemetryIngestLoss.record({
      receivedAt: new Date(Date.now() - 12 * 60_000),
      reason: TelemetryIngestLossReason.QueueLost,
    });

    expect(rejected.add).toHaveBeenCalledTimes(1);
    expect(rejected.add).toHaveBeenCalledWith(1, {
      "telemetry.signal": "unknown",
      "telemetry.surface": "queue",
      reason: "queue_lost",
    });
  });

  test("a batch whose scrub rules no try could read is written with the other losses, and counted where its job settles, not here (#12550)", async () => {
    const receivedAt: Date = new Date(Date.now() - 20_000);

    TelemetryIngestLoss.record({
      receivedAt: receivedAt,
      reason: TelemetryIngestLossReason.ScrubRulesUnreadable,
    });

    // ProcessTelemetry counts it, with its signal: not a second time here.
    expect(rejected.add).not.toHaveBeenCalled();
    expect(TelemetryIngestLoss.getPending()).toEqual({
      earliestReceivedAt: receivedAt,
      lostBatches: 1,
    });

    await TelemetryIngestLoss.flush();

    expect(written).toEqual([receivedAt]);
  });

  test("a queue loss is gathered and written with the other losses, as one stretch from the earliest", async () => {
    const now: number = Date.now();

    TelemetryIngestLoss.record({
      receivedAt: new Date(now - 3 * 60_000),
      reason: TelemetryIngestLossReason.StorageRefused,
    });
    TelemetryIngestLoss.record({
      receivedAt: new Date(now - 12 * 60_000),
      reason: TelemetryIngestLossReason.QueueLost,
    });

    expect(TelemetryIngestLoss.getPending()).toEqual({
      earliestReceivedAt: new Date(now - 12 * 60_000),
      lostBatches: 2,
    });

    await TelemetryIngestLoss.flush();

    expect(written).toEqual([new Date(now - 12 * 60_000)]);
    expect(clearCache).toHaveBeenCalledTimes(1);
  });

  test("a loss is recorded for one of four reasons, each named in the log", () => {
    expect(Object.values(TelemetryIngestLossReason).sort()).toEqual([
      "body-expired",
      "queue-lost",
      // A batch whose project's scrub rules no try could read (#12550).
      "scrub-rules-unreadable",
      "storage-refused",
    ]);
  });

  test("an arrival time that is no time, or one in the future, counts from now", () => {
    const before: number = Date.now();

    TelemetryIngestLoss.record({
      receivedAt: new Date("not a date"),
      reason: TelemetryIngestLossReason.StorageRefused,
    });
    TelemetryIngestLoss.record({
      receivedAt: new Date(before + 60 * 60_000),
      reason: TelemetryIngestLossReason.StorageRefused,
    });

    const pending: { earliestReceivedAt: Date } | null =
      TelemetryIngestLoss.getPending();

    expect(pending).not.toBeNull();
    expect(pending!.earliestReceivedAt.getTime()).toBeGreaterThanOrEqual(
      before,
    );
    expect(pending!.earliestReceivedAt.getTime()).toBeLessThanOrEqual(
      Date.now(),
    );
  });

  test("losses are written within a few seconds, not one write a batch", () => {
    expect(FLUSH_INTERVAL_MS).toBe(5_000);
  });

  test("a stretch is written with the batches lost and each reason's count, which OneUptime Health shows (#12761)", async () => {
    const now: number = Date.now();

    TelemetryIngestLoss.record({
      receivedAt: new Date(now - 4 * 60_000),
      reason: TelemetryIngestLossReason.StorageRefused,
    });
    TelemetryIngestLoss.record({
      receivedAt: new Date(now - 3 * 60_000),
      reason: TelemetryIngestLossReason.StorageRefused,
    });
    TelemetryIngestLoss.record({
      receivedAt: new Date(now - 2 * 60_000),
      reason: TelemetryIngestLossReason.BodyExpired,
    });
    // How many batches the queue held is not known: it is no batch here.
    TelemetryIngestLoss.record({
      receivedAt: new Date(now - 60_000),
      reason: TelemetryIngestLossReason.QueueLost,
    });

    await TelemetryIngestLoss.flush();

    expect(writtenCounts).toEqual([
      {
        lostBatches: 3,
        reasons: {
          [TelemetryIngestLossReason.StorageRefused]: 2,
          [TelemetryIngestLossReason.BodyExpired]: 1,
          [TelemetryIngestLossReason.QueueLost]: 1,
        },
      },
    ]);
  });

  test("a write that fails keeps its counts for the next one, added to what came meanwhile", async () => {
    const now: number = Date.now();
    writeLoss.mockRejectedValueOnce(new Error("Postgres unreachable"));

    TelemetryIngestLoss.record({
      receivedAt: new Date(now - 30 * 60_000),
      reason: TelemetryIngestLossReason.StorageRefused,
    });
    await TelemetryIngestLoss.flush();

    TelemetryIngestLoss.record({
      receivedAt: new Date(now - 60_000),
      reason: TelemetryIngestLossReason.StorageRefused,
    });
    await TelemetryIngestLoss.flush();

    // The write that failed was handed its counts too, and they were kept.
    expect(
      writeLoss.mock.calls.map(
        (
          call: [Date, (IngestLossCounts | undefined)?],
        ): IngestLossCounts | undefined => {
          return call[1];
        },
      ),
    ).toEqual([
      {
        lostBatches: 1,
        reasons: { [TelemetryIngestLossReason.StorageRefused]: 1 },
      },
      {
        lostBatches: 2,
        reasons: { [TelemetryIngestLossReason.StorageRefused]: 2 },
      },
    ]);
    expect(written).toEqual([new Date(now - 30 * 60_000)]);
    expect(writtenCounts).toEqual([
      {
        lostBatches: 2,
        reasons: { [TelemetryIngestLossReason.StorageRefused]: 2 },
      },
    ]);
  });

  /*
   * #12773: a queue that lost what it held names the queues that held jobs
   * then. Each process that saw it names the same jobs, so a flush keeps
   * the most each queue held, never their sum, and a write that fails keeps
   * them for the next.
   */
  test("a queue loss carries the queues that held jobs to the ledger, the most each held", async () => {
    const error: SpyInstance<typeof logger.error> = jest.spyOn(logger, "error");
    error.mockClear();
    writeLoss.mockRejectedValueOnce(new Error("Postgres unreachable"));

    TelemetryIngestLoss.record({
      receivedAt: new Date(Date.now() - 60_000),
      reason: TelemetryIngestLossReason.QueueLost,
      lostQueues: { WorkerNotifications: 40, Workflow: 3 },
    });
    await TelemetryIngestLoss.flush();

    TelemetryIngestLoss.record({
      receivedAt: new Date(Date.now() - 60_000),
      reason: TelemetryIngestLossReason.QueueLost,
      lostQueues: { WorkerNotifications: 42 },
    });
    TelemetryIngestLoss.record({
      receivedAt: new Date(Date.now() - 60_000),
      reason: TelemetryIngestLossReason.StorageRefused,
    });
    await TelemetryIngestLoss.flush();

    expect(writtenCounts).toEqual([
      {
        lostBatches: 1,
        reasons: {
          [TelemetryIngestLossReason.QueueLost]: 2,
          [TelemetryIngestLossReason.StorageRefused]: 1,
        },
        lostQueues: { WorkerNotifications: 42, Workflow: 3 },
      },
    ]);
    expect(
      error.mock.calls.some((call: Array<unknown>): boolean => {
        return String(call[0]).includes(
          "the jobs that waited in it, by queue: WorkerNotifications (42), Workflow (3)",
        );
      }),
    ).toBe(true);
  });

  test("a loss that names no queue is written without them", async () => {
    TelemetryIngestLoss.record({
      receivedAt: new Date(Date.now() - 60_000),
      reason: TelemetryIngestLossReason.QueueLost,
      lostQueues: {},
    });
    await TelemetryIngestLoss.flush();

    expect(writtenCounts[0]).not.toHaveProperty("lostQueues");
  });

  test("what a stretch lost is logged as an error, which Docker Compose's LOG_LEVEL=ERROR keeps", async () => {
    const error: SpyInstance<typeof logger.error> = jest.spyOn(logger, "error");
    const warn: SpyInstance<typeof logger.warn> = jest.spyOn(logger, "warn");
    // The logger is a mock for the whole file: only this flush's lines count.
    error.mockClear();
    warn.mockClear();

    TelemetryIngestLoss.record({
      receivedAt: new Date(Date.now() - 60_000),
      reason: TelemetryIngestLossReason.StorageRefused,
    });
    TelemetryIngestLoss.record({
      receivedAt: new Date(Date.now() - 60_000),
      reason: TelemetryIngestLossReason.QueueLost,
    });

    await TelemetryIngestLoss.flush();

    expect(warn).not.toHaveBeenCalled();
    expect(error).toHaveBeenCalledTimes(1);

    const line: string = String(error.mock.calls[0]![0]);

    expect(line).toContain("1 batch(es) could not be stored");
    expect(line).toContain("the queue's Valkey lost every batch it held");
    expect(line).toContain("storage-refused: 1");
    expect(line).toContain("queue-lost: 1");
  });
});
