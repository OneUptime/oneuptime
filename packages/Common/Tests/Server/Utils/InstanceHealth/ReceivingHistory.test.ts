import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import InstanceIngestLossPeriodService, {
  IngestLossStretch,
} from "../../../../Server/Services/InstanceIngestLossPeriodService";
import InstanceReceivingPeriodService, {
  ReceivingLedgerRead,
} from "../../../../Server/Services/InstanceReceivingPeriodService";
import { readReceivingHistory } from "../../../../Server/Utils/InstanceHealth/ReceivingHistory";
import { ReceivingHistory } from "../../../../Types/InstallationHealth/ReceivingHistory";
import { TelemetryIngestLossReason } from "../../../../Types/Telemetry/TelemetryIngestLossReason";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import { DataSource } from "typeorm";

/*
 * What OneUptime Health reads of when it was not receiving and the telemetry
 * it lost (Server/Utils/InstanceHealth/ReceivingHistory, #12761): both
 * records, fresh, over a window a day wider on either side than asked, so a
 * process whose clock is off never leaves a stretch out - and nothing at all
 * while PostgreSQL, which keeps them, is not there.
 */

const MINUTE: number = 60_000;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;
// The database's clock, a little ahead of this process's.
const DATABASE_NOW: Date = new Date(Date.now() + 2 * MINUTE);

let readLedger: SpyInstance<typeof InstanceReceivingPeriodService.readLedger>;
let readLossStretches: SpyInstance<
  typeof InstanceIngestLossPeriodService.readLossStretches
>;

beforeEach(() => {
  jest
    .spyOn(PostgresAppInstance, "getDataSource")
    .mockReturnValue({} as DataSource);
  jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);

  readLedger = jest
    .spyOn(InstanceReceivingPeriodService, "readLedger")
    .mockResolvedValue({
      periods: [
        {
          startedAt: new Date(DATABASE_NOW.getTime() - 10 * DAY),
          lastReceivingAt: new Date(DATABASE_NOW.getTime() - 3 * HOUR),
        },
        {
          startedAt: new Date(DATABASE_NOW.getTime() - 3 * HOUR + 10 * MINUTE),
          lastReceivingAt: DATABASE_NOW,
        },
      ],
      latestReceivingAt: DATABASE_NOW,
      now: DATABASE_NOW,
    } as ReceivingLedgerRead);

  readLossStretches = jest
    .spyOn(InstanceIngestLossPeriodService, "readLossStretches")
    .mockResolvedValue([
      {
        startedAt: new Date(DATABASE_NOW.getTime() - 2 * HOUR),
        lastLostAt: new Date(DATABASE_NOW.getTime() - HOUR),
        lostBatches: 40,
        reasons: { [TelemetryIngestLossReason.StorageRefused]: 40 },
      },
    ] as Array<IngestLossStretch>);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("readReceivingHistory", () => {
  test("reads both records and says what they hold over the days asked, on the database's clock", async () => {
    const history: ReceivingHistory | null = await readReceivingHistory({
      days: 7,
    });

    expect(history).not.toBe(null);
    expect(history!.readAt).toEqual(DATABASE_NOW);
    expect(history!.startsAt).toEqual(
      new Date(DATABASE_NOW.getTime() - 7 * DAY),
    );
    expect(history!.outages).toEqual([
      {
        startsAt: new Date(DATABASE_NOW.getTime() - 3 * HOUR),
        endsAt: new Date(DATABASE_NOW.getTime() - 3 * HOUR + 10 * MINUTE),
        isOngoing: false,
      },
    ]);
    expect(history!.losses).toHaveLength(1);
    expect(history!.losses[0]!.lostBatches).toBe(40);
  });

  test("reads a day more on either side than asked, so a clock that is off leaves nothing out", async () => {
    const before: number = Date.now();

    await readReceivingHistory({ days: 30 });

    const after: number = Date.now();
    const window: { startsAt: Date; endsAt: Date } =
      readLedger.mock.calls[0]![0];

    expect(window.startsAt.getTime()).toBeGreaterThanOrEqual(before - 31 * DAY);
    expect(window.startsAt.getTime()).toBeLessThanOrEqual(after - 31 * DAY);
    expect(window.endsAt.getTime()).toBeGreaterThanOrEqual(before + DAY);
    expect(readLossStretches.mock.calls[0]![0]).toEqual(window);
  });

  test("a number of days that is none reads one", async () => {
    const history: ReceivingHistory | null = await readReceivingHistory({
      days: Number.NaN,
    });

    expect(history!.days).toBe(1);
  });

  test("reads nothing while PostgreSQL is not there", async () => {
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(false);

    expect(await readReceivingHistory({ days: 7 })).toBe(null);
    expect(readLedger).not.toHaveBeenCalled();
    expect(readLossStretches).not.toHaveBeenCalled();
  });

  test("a read that fails is the caller's to say, never an empty history", async () => {
    readLossStretches.mockRejectedValueOnce(new Error("statement timeout"));

    await expect(readReceivingHistory({ days: 7 })).rejects.toThrow(
      "statement timeout",
    );
  });
});
