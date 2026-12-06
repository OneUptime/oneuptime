import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

jest.mock("../../../Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: jest.fn(),
      isConnected: jest.fn(() => {
        return false;
      }),
      checkConnnectionStatus: jest.fn(),
    },
  };
});

jest.mock("../../../Server/Utils/Logger");

import InstanceIngestLossPeriodService, {
  IngestLossCounts,
  IngestLossStretch,
} from "../../../Server/Services/InstanceIngestLossPeriodService";
import logger from "../../../Server/Utils/Logger";
import { TelemetryIngestLossReason } from "../../../Types/Telemetry/TelemetryIngestLossReason";
import { RECEIVING_GAP_THRESHOLD_MS } from "../../../Utils/Telemetry/ReceivingGaps";

/*
 * What the ingest-loss ledger is handed and reads back of what was lost in
 * each stretch (#12761), without a database: the statements' parameters, the
 * rows read back, and a database whose migrations have not added the counts
 * yet - a process that started before they ran still records the stretch,
 * which is what keeps monitors from paging for that time.
 *
 * The SQL itself runs against Postgres in
 * InstanceIngestLossPeriodPostgres.test.ts.
 */

type Query = Mock<
  (sql: string, parameters?: Array<unknown>) => Promise<unknown>
>;

let query: Query;

// A Postgres error as TypeORM throws it.
const postgresError: (code: string) => Error = (code: string): Error => {
  return Object.assign(new Error(`column error ${code}`), {
    driverError: { code: code },
  });
};

beforeEach(() => {
  query = jest.fn(async (): Promise<unknown> => {
    return [{ startedCount: 1 }];
  });

  jest
    .spyOn(InstanceIngestLossPeriodService, "getRepository")
    .mockReturnValue({ manager: { query } } as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("recording a loss with what was lost", () => {
  test("hands the statement the batches and each reason's count, and the most it adds up to", async () => {
    const arrivedAt: Date = new Date("2026-12-04T10:00:00.000Z");

    expect(
      await InstanceIngestLossPeriodService.recordLoss(arrivedAt, {
        lostBatches: 12.7,
        reasons: {
          [TelemetryIngestLossReason.StorageRefused]: 12,
          [TelemetryIngestLossReason.QueueLost]: 1,
          [TelemetryIngestLossReason.BodyExpired]: 0,
        },
      }),
    ).toBe(true);

    const [sql, parameters] = query.mock.calls[0]!;

    expect(sql).toContain('"lostBatches"');
    expect(parameters).toEqual([
      arrivedAt,
      90,
      12,
      JSON.stringify({
        [TelemetryIngestLossReason.StorageRefused]: 12,
        [TelemetryIngestLossReason.QueueLost]: 1,
      }),
      1_000_000_000_000_000,
    ]);
  });

  test("a count that is no count is none", async () => {
    await InstanceIngestLossPeriodService.recordLoss(new Date(), {
      lostBatches: Number.NaN,
      reasons: {
        [TelemetryIngestLossReason.StorageRefused]: -4,
        // A name that is no reason is never kept.
        ...({ "disk-full": 3 } as Record<string, number>),
      },
    });

    const parameters: Array<unknown> = query.mock.calls[0]![1]!;

    expect(parameters[2]).toBe(0);
    expect(parameters[3]).toBe("{}");
  });

  test("without counts, a stretch's counts are left as they were", async () => {
    await InstanceIngestLossPeriodService.recordLoss(new Date());

    const parameters: Array<unknown> = query.mock.calls[0]![1]!;

    expect(parameters[2]).toBe(null);
    expect(parameters[3]).toBe(null);
  });

  test("on a database whose migrations have not added the counts, the stretch is still recorded, without them", async () => {
    const arrivedAt: Date = new Date("2026-12-04T10:00:00.000Z");

    query
      .mockRejectedValueOnce(postgresError("42703"))
      .mockResolvedValueOnce([{ startedCount: 0 }]);

    expect(
      await InstanceIngestLossPeriodService.recordLoss(arrivedAt, {
        lostBatches: 1,
        reasons: { [TelemetryIngestLossReason.StorageRefused]: 1 },
      }),
    ).toBe(false);

    expect(query).toHaveBeenCalledTimes(2);

    const [sql, parameters] = query.mock.calls[1]!;

    expect(sql).not.toContain('"lostBatches"');
    expect(sql).not.toContain('"reasons"');
    expect(parameters).toEqual([arrivedAt, 90]);
  });

  test("any other error is the caller's, as before", async () => {
    query.mockRejectedValueOnce(postgresError("57P01"));

    await expect(
      InstanceIngestLossPeriodService.recordLoss(new Date(), {
        lostBatches: 1,
        reasons: { [TelemetryIngestLossReason.StorageRefused]: 1 },
      }),
    ).rejects.toThrow("column error 57P01");
    expect(query).toHaveBeenCalledTimes(1);
  });
});

/*
 * #12773: a loss of the queue's Valkey names the queues that held jobs then,
 * on the stretch just recorded, in a statement of its own after the
 * stretch's - which never fails the recording.
 */
describe("recording the queues a loss took jobs from", () => {
  const lost: IngestLossCounts = {
    lostBatches: 1,
    reasons: { [TelemetryIngestLossReason.QueueLost]: 1 },
    lostQueues: { WorkerNotifications: 42, Workflow: 3 },
  };

  test("names them on the most recent stretch, after the stretch is recorded", async () => {
    const arrivedAt: Date = new Date("2026-12-04T10:00:00.000Z");

    expect(
      await InstanceIngestLossPeriodService.recordLoss(arrivedAt, lost),
    ).toBe(true);

    expect(query).toHaveBeenCalledTimes(2);

    // The stretch's own statement is as it was.
    expect(query.mock.calls[0]![0]).not.toContain('"lostQueues"');
    expect(query.mock.calls[0]![1]).toHaveLength(5);

    const [sql, parameters] = query.mock.calls[1]!;

    expect(sql).toContain('UPDATE "InstanceIngestLossPeriod"');
    expect(sql).toContain('"lostQueues"');
    expect(parameters).toEqual([
      JSON.stringify({ WorkerNotifications: 42, Workflow: 3 }),
      1_000_000_000_000_000,
      RECEIVING_GAP_THRESHOLD_MS / 1000,
    ]);
  });

  test("only counts that are counts, of names that are queue names, are handed on", async () => {
    await InstanceIngestLossPeriodService.recordLoss(new Date(), {
      ...lost,
      lostQueues: {
        Workflow: 2.9,
        Worker: 0,
        Runbook: -3,
        "bull:Worker:wait": 7,
      },
    });

    expect(query.mock.calls[1]![1]![0]).toBe(JSON.stringify({ Workflow: 2 }));
  });

  test("a loss that names no queue sends no second statement", async () => {
    await InstanceIngestLossPeriodService.recordLoss(new Date(), {
      ...lost,
      lostQueues: {},
    });
    await InstanceIngestLossPeriodService.recordLoss(new Date(), {
      lostBatches: 1,
      reasons: { [TelemetryIngestLossReason.QueueLost]: 1 },
    });
    await InstanceIngestLossPeriodService.recordLoss(new Date());

    expect(query).toHaveBeenCalledTimes(3);
  });

  test("on a database whose migrations have not added the queues, the stretch is recorded and names none", async () => {
    const warn: ReturnType<typeof jest.spyOn> = jest
      .spyOn(logger, "warn")
      .mockImplementation((): void => {});

    query
      .mockResolvedValueOnce([{ startedCount: 1 }])
      .mockRejectedValueOnce(postgresError("42703"));

    expect(
      await InstanceIngestLossPeriodService.recordLoss(new Date(), lost),
    ).toBe(true);
    expect(query).toHaveBeenCalledTimes(2);
    expect(warn).toHaveBeenCalled();
  });

  test("on a database whose migrations have added neither the counts nor the queues, the stretch is still recorded", async () => {
    jest.spyOn(logger, "warn").mockImplementation((): void => {});

    query
      .mockRejectedValueOnce(postgresError("42703"))
      .mockResolvedValueOnce([{ startedCount: 1 }])
      .mockRejectedValueOnce(postgresError("42703"));

    expect(
      await InstanceIngestLossPeriodService.recordLoss(new Date(), lost),
    ).toBe(true);
    expect(query).toHaveBeenCalledTimes(3);
    expect(query.mock.calls[1]![0]).not.toContain('"lostBatches"');
  });

  test("any other error naming them is logged, never thrown: a recording tried again would count its batches twice", async () => {
    const error: ReturnType<typeof jest.spyOn> = jest
      .spyOn(logger, "error")
      .mockImplementation((): void => {});

    query
      .mockResolvedValueOnce([{ startedCount: 0 }])
      .mockRejectedValueOnce(postgresError("57P01"));

    expect(
      await InstanceIngestLossPeriodService.recordLoss(new Date(), lost),
    ).toBe(false);
    expect(error).toHaveBeenCalled();
  });
});

describe("reading the stretches with what was lost in them", () => {
  const window: { startsAt: Date; endsAt: Date } = {
    startsAt: new Date("2026-11-27T12:00:00.000Z"),
    endsAt: new Date("2026-12-04T12:00:00.000Z"),
  };

  test("reads them oldest first, with their counts as numbers and only the reasons there are", async () => {
    // Postgres hands them back newest first.
    query.mockResolvedValueOnce([
      {
        startedAt: "2026-12-04T10:00:00.000Z",
        lastLostAt: "2026-12-04T10:30:00.000Z",
        lostBatches: "4210",
        reasons: { "storage-refused": "4210", "queue-lost": 1, other: 9 },
      },
      {
        startedAt: new Date("2026-12-01T08:00:00.000Z"),
        lastLostAt: new Date("2026-12-01T08:05:00.000Z"),
        lostBatches: null,
        reasons: null,
      },
      { startedAt: "not a date", lastLostAt: "2026-12-01T08:05:00.000Z" },
    ]);

    const stretches: Array<IngestLossStretch> =
      await InstanceIngestLossPeriodService.readLossStretches(window);

    expect(query.mock.calls[0]![1]).toEqual([window.startsAt, window.endsAt]);
    expect(stretches).toEqual([
      {
        startedAt: new Date("2026-12-01T08:00:00.000Z"),
        lastLostAt: new Date("2026-12-01T08:05:00.000Z"),
        lostBatches: null,
        reasons: null,
      },
      {
        startedAt: new Date("2026-12-04T10:00:00.000Z"),
        lastLostAt: new Date("2026-12-04T10:30:00.000Z"),
        lostBatches: 4210,
        reasons: {
          [TelemetryIngestLossReason.StorageRefused]: 4210,
          [TelemetryIngestLossReason.QueueLost]: 1,
        },
      },
    ]);
  });

  test("reasons kept as text are read too", async () => {
    query.mockResolvedValueOnce([
      {
        startedAt: "2026-12-04T10:00:00.000Z",
        lastLostAt: "2026-12-04T10:30:00.000Z",
        lostBatches: 2,
        reasons: '{"body-expired": 2}',
      },
    ]);

    const [stretch] =
      await InstanceIngestLossPeriodService.readLossStretches(window);

    expect(stretch!.reasons).toEqual({
      [TelemetryIngestLossReason.BodyExpired]: 2,
    });
  });

  test("on a database whose migrations have not added the counts, reads the stretches without them", async () => {
    query
      .mockRejectedValueOnce(postgresError("42703"))
      .mockRejectedValueOnce(postgresError("42703"))
      .mockResolvedValueOnce([
        {
          startedAt: "2026-12-04T10:00:00.000Z",
          lastLostAt: "2026-12-04T10:30:00.000Z",
        },
      ]);

    const stretches: Array<IngestLossStretch> =
      await InstanceIngestLossPeriodService.readLossStretches(window);

    expect(query).toHaveBeenCalledTimes(3);
    expect(query.mock.calls[2]![0]).not.toContain('"lostBatches"');
    expect(stretches).toEqual([
      {
        startedAt: new Date("2026-12-04T10:00:00.000Z"),
        lastLostAt: new Date("2026-12-04T10:30:00.000Z"),
        lostBatches: null,
        reasons: null,
      },
    ]);
  });

  test("reads the queues a loss took jobs from, and only those that are queues with jobs (#12773)", async () => {
    query.mockResolvedValueOnce([
      {
        startedAt: "2026-12-04T10:00:00.000Z",
        lastLostAt: "2026-12-04T10:00:30.000Z",
        lostBatches: 0,
        reasons: { "queue-lost": 1 },
        lostQueues: {
          WorkerNotifications: "42",
          Workflow: 3,
          Worker: 0,
          "not a queue": 5,
        },
      },
      {
        startedAt: "2026-12-01T08:00:00.000Z",
        lastLostAt: "2026-12-01T08:05:00.000Z",
        lostBatches: 4,
        reasons: { "storage-refused": 4 },
        lostQueues: null,
      },
    ]);

    const stretches: Array<IngestLossStretch> =
      await InstanceIngestLossPeriodService.readLossStretches(window);

    expect(query.mock.calls[0]![0]).toContain('"lostQueues"');
    expect(stretches[0]).not.toHaveProperty("lostQueues");
    expect(stretches[1]!.lostQueues).toEqual({
      WorkerNotifications: 42,
      Workflow: 3,
    });
  });

  test("on a database whose migrations have added the counts but not the queues, reads the counts", async () => {
    query.mockRejectedValueOnce(postgresError("42703")).mockResolvedValueOnce([
      {
        startedAt: "2026-12-04T10:00:00.000Z",
        lastLostAt: "2026-12-04T10:30:00.000Z",
        lostBatches: "7",
        reasons: { "queue-lost": 1 },
      },
    ]);

    const stretches: Array<IngestLossStretch> =
      await InstanceIngestLossPeriodService.readLossStretches(window);

    expect(query).toHaveBeenCalledTimes(2);
    expect(query.mock.calls[1]![0]).not.toContain('"lostQueues"');
    expect(query.mock.calls[1]![0]).toContain('"lostBatches"');
    expect(stretches).toEqual([
      {
        startedAt: new Date("2026-12-04T10:00:00.000Z"),
        lastLostAt: new Date("2026-12-04T10:30:00.000Z"),
        lostBatches: 7,
        reasons: { [TelemetryIngestLossReason.QueueLost]: 1 },
      },
    ]);
  });

  test("any other error reading them is the caller's", async () => {
    query.mockRejectedValueOnce(postgresError("57P01"));

    await expect(
      InstanceIngestLossPeriodService.readLossStretches(window),
    ).rejects.toThrow("column error 57P01");
    expect(query).toHaveBeenCalledTimes(1);
  });
});
