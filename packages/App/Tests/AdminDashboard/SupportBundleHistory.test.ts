import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  SUPPORT_BUNDLE_HISTORY_DAYS,
  SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES,
  getSupportBundleHistory,
} from "../../API/SupportBundleHistory";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import InstanceHealthLogService from "Common/Server/Services/InstanceHealthLogService";
import InstanceIngestLossPeriodService from "Common/Server/Services/InstanceIngestLossPeriodService";
import InstanceReceivingPeriodService from "Common/Server/Services/InstanceReceivingPeriodService";
import logger from "Common/Server/Utils/Logger";
import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "Common/Models/DatabaseModels/InstanceHealthLog";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import { ReceivingGapReason } from "Common/Utils/Telemetry/ReceivingGaps";
import type { SpyInstance } from "jest-mock";

/*
 * THE LAST 30 DAYS OF HEALTH HISTORY IN THE SUPPORT BUNDLE (#12796): the
 * instance health log, when OneUptime was not receiving, and when it lost
 * telemetry it had taken in - each the newest first, bounded, scrubbed,
 * and each read on its own, so one that cannot be read never hides the
 * others.
 */

const NOW: Date = new Date("2026-12-04T12:00:00.000Z");
const DAY_MS: number = 24 * 60 * 60 * 1000;
const SECRET: string = "hunter2";

const ago: (ms: number) => Date = (ms: number): Date => {
  return new Date(NOW.getTime() - ms);
};

const healthLog: (patch: Partial<InstanceHealthLog>) => InstanceHealthLog = (
  patch: Partial<InstanceHealthLog>,
): InstanceHealthLog => {
  const log: InstanceHealthLog = new InstanceHealthLog();

  Object.assign(log, patch);

  return log;
};

let findBy: SpyInstance<typeof InstanceHealthLogService.findBy>;
let readLedger: SpyInstance<typeof InstanceReceivingPeriodService.readLedger>;
let readLossPeriods: SpyInstance<
  typeof InstanceIngestLossPeriodService.readLossPeriods
>;

beforeEach(() => {
  jest
    .spyOn(PostgresAppInstance, "getDataSource")
    .mockReturnValue(
      {} as ReturnType<typeof PostgresAppInstance.getDataSource>,
    );
  jest.spyOn(logger, "error").mockImplementation((): void => {
    return undefined;
  });

  findBy = jest.spyOn(InstanceHealthLogService, "findBy").mockResolvedValue([
    healthLog({
      createdAt: ago(DAY_MS),
      eventType: InstanceHealthLogEventType.ClickHouseDataPruning,
      status: InstanceHealthLogStatus.Succeeded,
      message: `Pruned after connect postgres://oneuptime:${SECRET}@db:5432/oneuptime failed`,
      capacityBeforePercent: 91,
      capacityAfterPercent: 70,
      metadata: { partitions: ["202611"], password: SECRET },
    }),
  ]);
  readLedger = jest
    .spyOn(InstanceReceivingPeriodService, "readLedger")
    .mockResolvedValue({
      periods: [
        { startedAt: ago(10 * DAY_MS), lastReceivingAt: ago(5 * DAY_MS) },
        {
          startedAt: new Date(ago(5 * DAY_MS).getTime() + 60 * 60 * 1000),
          lastReceivingAt: ago(60 * 1000),
        },
      ],
      latestReceivingAt: ago(60 * 1000),
      now: NOW,
    });
  readLossPeriods = jest
    .spyOn(InstanceIngestLossPeriodService, "readLossPeriods")
    .mockResolvedValue([
      { startedAt: ago(3 * DAY_MS), lastLostAt: ago(3 * DAY_MS - 60_000) },
      { startedAt: ago(2 * DAY_MS), lastLostAt: ago(2 * DAY_MS - 60_000) },
    ]);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("getSupportBundleHistory", () => {
  test("holds the last 30 days: the instance health log, when OneUptime was not receiving, and the telemetry it lost - the newest first", async () => {
    const history: JSONObject = await getSupportBundleHistory(NOW);

    expect(history["windowDays"]).toBe(SUPPORT_BUNDLE_HISTORY_DAYS);
    expect(history["since"]).toBe(ago(30 * DAY_MS).toISOString());

    // The log: the window's, newest first, one more asked than listed.
    const options: Parameters<typeof InstanceHealthLogService.findBy>[0] =
      findBy.mock.calls[0]![0];

    expect(options.query).toHaveProperty("createdAt");
    expect(options.sort).toEqual({ createdAt: SortOrder.Descending });
    expect(options.limit).toBe(SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES + 1);

    const log: JSONObject = history["instanceHealthLog"] as JSONObject;

    expect(log["isTruncated"]).toBe(false);
    expect(log["error"]).toBeNull();
    expect((log["entries"] as JSONArray)[0]).toMatchObject({
      createdAt: ago(DAY_MS).toISOString(),
      eventType: "ClickHouseDataPruning",
      capacityBeforePercent: 91,
      capacityAfterPercent: 70,
      message:
        "Pruned after connect postgres://oneuptime:***REDACTED***@db:5432/oneuptime failed",
      metadata: { partitions: ["202611"], password: "***REDACTED***" },
    });

    // The ledger, over the window.
    expect(readLedger).toHaveBeenCalledWith({
      startsAt: ago(30 * DAY_MS),
      endsAt: NOW,
    });
    expect(history["notReceiving"]).toEqual({
      gaps: [
        {
          startsAt: new Date(
            ago(5 * DAY_MS).getTime() + 60 * 60 * 1000,
          ).toISOString(),
          endsAt: new Date(
            ago(5 * DAY_MS).getTime() + 62 * 60 * 1000,
          ).toISOString(),
          reason: ReceivingGapReason.Reconnecting,
        },
        {
          startsAt: ago(5 * DAY_MS).toISOString(),
          endsAt: new Date(
            ago(5 * DAY_MS).getTime() + 60 * 60 * 1000,
          ).toISOString(),
          reason: ReceivingGapReason.NotReceiving,
        },
      ],
      latestReceivingAt: ago(60 * 1000).toISOString(),
      isTruncated: false,
      error: null,
    });

    expect(history["ingestLoss"]).toEqual({
      periods: [
        {
          startedAt: ago(2 * DAY_MS).toISOString(),
          lastLostAt: ago(2 * DAY_MS - 60_000).toISOString(),
        },
        {
          startedAt: ago(3 * DAY_MS).toISOString(),
          lastLostAt: ago(3 * DAY_MS - 60_000).toISOString(),
        },
      ],
      isTruncated: false,
      error: null,
    });

    // Not recorded by this release: said so.
    expect(history["findingPeriods"]).toBeNull();
    expect(history["findingPeriodsNote"]).toEqual(expect.any(String));
    expect(JSON.stringify(history)).not.toContain(SECRET);
  });

  test("lists at most SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES of each, and says when it was cut short", async () => {
    const logs: Array<InstanceHealthLog> = [];
    const losses: Array<{ startedAt: Date; lastLostAt: Date }> = [];

    for (let i: number = 0; i <= SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES; i++) {
      logs.push(
        healthLog({ createdAt: ago(i * 60_000), message: `entry ${i}` }),
      );
      losses.push({
        startedAt: ago((SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES + 1 - i) * 60_000),
        lastLostAt: ago((SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES + 1 - i) * 60_000),
      });
    }

    findBy.mockResolvedValue(logs);
    readLossPeriods.mockResolvedValue(losses);

    const history: JSONObject = await getSupportBundleHistory(NOW);
    const log: JSONObject = history["instanceHealthLog"] as JSONObject;
    const loss: JSONObject = history["ingestLoss"] as JSONObject;

    expect(log["isTruncated"]).toBe(true);
    expect(log["entries"]).toHaveLength(SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES);
    expect((log["entries"] as JSONArray)[0]).toMatchObject({
      message: "entry 0",
    });
    expect(loss["isTruncated"]).toBe(true);
    expect(loss["periods"]).toHaveLength(SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES);
    // The newest first: the oldest is the one left out.
    expect((loss["periods"] as JSONArray)[0]).toEqual({
      startedAt: ago(60_000).toISOString(),
      lastLostAt: ago(60_000).toISOString(),
    });
  });

  test("a part that cannot be read says why, scrubbed, and the others are still read", async () => {
    readLedger.mockRejectedValue(
      new Error(`connect postgres://oneuptime:${SECRET}@db:5432 refused`),
    );

    const history: JSONObject = await getSupportBundleHistory(NOW);
    const notReceiving: JSONObject = history["notReceiving"] as JSONObject;

    expect(notReceiving["gaps"]).toEqual([]);
    expect(notReceiving["error"]).toContain("could not be read");
    expect(JSON.stringify(history)).not.toContain(SECRET);
    expect(
      (history["instanceHealthLog"] as JSONObject)["entries"],
    ).toHaveLength(1);
    expect((history["ingestLoss"] as JSONObject)["periods"]).toHaveLength(2);
  });

  test("with Postgres not connected, reads nothing and says so", async () => {
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(null);

    const history: JSONObject = await getSupportBundleHistory(NOW);

    for (const part of ["instanceHealthLog", "notReceiving", "ingestLoss"]) {
      expect((history[part] as JSONObject)["error"]).toBe(
        "Postgres is not connected.",
      );
    }

    expect(findBy).not.toHaveBeenCalled();
    expect(readLedger).not.toHaveBeenCalled();
    expect(readLossPeriods).not.toHaveBeenCalled();
  });
});
