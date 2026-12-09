import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  HISTORY_ELSEWHERE_NOTE,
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
import { INSTALLATION_HEALTH_HISTORY_DEFAULT_DAYS } from "Common/Types/InstallationHealth/InstallationHealthHistory";
import { RECEIVING_HISTORY_BUNDLE_DAYS } from "Common/Types/InstallationHealth/ReceivingHistory";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import type { SpyInstance } from "jest-mock";
import {
  MESSAGE_WITH_A_SECRET,
  MESSAGE_WITH_A_SECRET_SCRUBBED,
} from "./MessageWithASecret";

/*
 * THE LAST 30 DAYS OF HEALTH HISTORY IN THE SUPPORT BUNDLE (#12796): the
 * instance health log, the newest first, bounded and scrubbed, under
 * `history`.
 *
 * When OneUptime was not receiving and the telemetry it lost were read here
 * too, until the bundle gained `receivingHistory` (#12761), which reads the
 * same two records with the batches lost and why; and when each finding was
 * open was left for #12786, whose record the bundle now holds as
 * `doctorHistory`. Merged, each record is read once: `history` names where
 * the other two are, and covers the same month.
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
  // The bundle's receivingHistory reads these records: `history` never does.
  readLedger = jest
    .spyOn(InstanceReceivingPeriodService, "readLedger")
    .mockResolvedValue({
      periods: [],
      latestReceivingAt: null,
      now: NOW,
    });
  readLossPeriods = jest
    .spyOn(InstanceIngestLossPeriodService, "readLossPeriods")
    .mockResolvedValue([]);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("getSupportBundleHistory", () => {
  test("holds the last 30 days of the instance health log, the newest first and scrubbed, and names where the bundle keeps the rest of the month", async () => {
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
    expect(JSON.stringify(history)).not.toContain(SECRET);

    // The rest of the month is in the bundle's receivingHistory and doctorHistory, each read once.
    expect(history["note"]).toBe(HISTORY_ELSEWHERE_NOTE);
    expect(HISTORY_ELSEWHERE_NOTE).toContain("`receivingHistory`");
    expect(HISTORY_ELSEWHERE_NOTE).toContain("`doctorHistory`");
    expect(Object.keys(history).sort()).toEqual([
      "instanceHealthLog",
      "maxEntries",
      "note",
      "since",
      "windowDays",
    ]);
    expect(readLedger).not.toHaveBeenCalled();
    expect(readLossPeriods).not.toHaveBeenCalled();
  });

  test("covers the same month as the bundle's receivingHistory (#12761) and doctorHistory (#12786)", () => {
    expect(SUPPORT_BUNDLE_HISTORY_DAYS).toBe(30);
    expect(RECEIVING_HISTORY_BUNDLE_DAYS).toBe(SUPPORT_BUNDLE_HISTORY_DAYS);
    expect(INSTALLATION_HEALTH_HISTORY_DEFAULT_DAYS).toBe(
      SUPPORT_BUNDLE_HISTORY_DAYS,
    );
  });

  test("lists at most SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES, and says when it was cut short", async () => {
    const logs: Array<InstanceHealthLog> = [];

    for (let i: number = 0; i <= SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES; i++) {
      logs.push(
        healthLog({ createdAt: ago(i * 60_000), message: `entry ${i}` }),
      );
    }

    findBy.mockResolvedValue(logs);

    const history: JSONObject = await getSupportBundleHistory(NOW);
    const log: JSONObject = history["instanceHealthLog"] as JSONObject;

    expect(log["isTruncated"]).toBe(true);
    expect(log["entries"]).toHaveLength(SUPPORT_BUNDLE_HISTORY_MAX_ENTRIES);
    // The newest first: the oldest is the one left out.
    expect((log["entries"] as JSONArray)[0]).toMatchObject({
      message: "entry 0",
    });
  });

  test("a log that cannot be read says why, scrubbed", async () => {
    findBy.mockRejectedValue(
      new Error(`connect postgres://oneuptime:${SECRET}@db:5432 refused`),
    );

    const history: JSONObject = await getSupportBundleHistory(NOW);
    const log: JSONObject = history["instanceHealthLog"] as JSONObject;

    expect(log["entries"]).toEqual([]);
    expect(log["error"]).toContain("could not be read");
    expect(JSON.stringify(history)).not.toContain(SECRET);
    expect(history["note"]).toBe(HISTORY_ELSEWHERE_NOTE);
  });

  test("a log entry, and why the log could not be read, keep their words, the word after a keyword too, with the secret out (#13393)", async () => {
    findBy.mockResolvedValue([
      healthLog({ createdAt: ago(DAY_MS), message: MESSAGE_WITH_A_SECRET }),
    ]);

    let log: JSONObject = (await getSupportBundleHistory(NOW))[
      "instanceHealthLog"
    ] as JSONObject;

    expect((log["entries"] as JSONArray)[0]).toMatchObject({
      message: MESSAGE_WITH_A_SECRET_SCRUBBED,
    });

    findBy.mockRejectedValue(new Error(MESSAGE_WITH_A_SECRET));

    log = (await getSupportBundleHistory(NOW))[
      "instanceHealthLog"
    ] as JSONObject;

    expect(log["error"]).toBe(
      `The instance health log could not be read: ${MESSAGE_WITH_A_SECRET_SCRUBBED}`,
    );
  });

  test("with Postgres not connected, reads nothing and says so", async () => {
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(null);

    const history: JSONObject = await getSupportBundleHistory(NOW);

    expect((history["instanceHealthLog"] as JSONObject)["error"]).toBe(
      "Postgres is not connected.",
    );
    expect(findBy).not.toHaveBeenCalled();
    expect(readLedger).not.toHaveBeenCalled();
    expect(readLossPeriods).not.toHaveBeenCalled();
  });
});
