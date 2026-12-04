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
  IngestLossStretch,
} from "../../../Server/Services/InstanceIngestLossPeriodService";
import { TelemetryIngestLossReason } from "../../../Types/Telemetry/TelemetryIngestLossReason";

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
    query.mockRejectedValueOnce(postgresError("42703")).mockResolvedValueOnce([
      {
        startedAt: "2026-12-04T10:00:00.000Z",
        lastLostAt: "2026-12-04T10:30:00.000Z",
      },
    ]);

    const stretches: Array<IngestLossStretch> =
      await InstanceIngestLossPeriodService.readLossStretches(window);

    expect(query.mock.calls[1]![0]).not.toContain('"lostBatches"');
    expect(stretches).toEqual([
      {
        startedAt: new Date("2026-12-04T10:00:00.000Z"),
        lastLostAt: new Date("2026-12-04T10:30:00.000Z"),
        lostBatches: null,
        reasons: null,
      },
    ]);
  });
});
