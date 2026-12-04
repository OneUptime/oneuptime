import InstanceHealthCheckRunService from "../../../../Server/Services/InstanceHealthCheckRunService";
import InstanceHealthFindingPeriodService from "../../../../Server/Services/InstanceHealthFindingPeriodService";
import {
  pruneInstallationHealthHistory,
  readInstallationHealthHistory,
  recordInstallationHealthCheck,
} from "../../../../Server/Utils/InstanceHealth/InstallationHealthHistory";
import {
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../../Types/InstallationHealth/InstallationHealth";
import {
  InstallationHealthHistoryAnswer,
  InstallationHealthOpenPeriod,
  InstallationHealthRecordedCheck,
  INSTALLATION_HEALTH_HISTORY_MAX_PERIODS,
} from "../../../../Types/InstallationHealth/InstallationHealthHistory";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * THE RECORD OF WHAT NEEDED ATTENTION, ON THE SERVER (#12786).
 *
 * One check of the doctor, kept: the periods it opens, sees again, clears
 * and closes, and the check itself - and what it changed, for the job that
 * tells master admins once when a finding opens and once when it clears
 * (#12788). Read back for a window of days in the reader's zone.
 */

const CHECKED_AT: string = "2026-12-04T03:00:00.000Z";

function finding(
  id: string,
  level: InstallationHealthLevel = InstallationHealthLevel.Fix,
): InstallationHealthFinding {
  return {
    id: id,
    level: level,
    title: "Background jobs",
    words: "Jobs are waiting.",
    fix: null,
    values: {},
    adminPath: null,
    guidePath: null,
    sentence: "Jobs are waiting.",
    fixSentence: null,
  };
}

function answer(
  findings: Array<InstallationHealthFinding>,
): InstallationHealthAnswer {
  return {
    findings: findings,
    checked: Object.values(InstallationHealthCheck),
    version: {
      current: "18.1.0",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    products: null,
    addressProof: null,
    checkedAt: CHECKED_AT,
  };
}

function openPeriod(
  data: Partial<InstallationHealthOpenPeriod> & { findingKey: string },
): InstallationHealthOpenPeriod {
  return {
    id: `period-${data.findingKey}`,
    level: InstallationHealthLevel.Fix,
    checkCount: 1,
    clearCheckCount: 0,
    clearedAt: null,
    openedAt: new Date("2026-12-04T02:10:00.000Z"),
    lastFinding: finding(data.findingKey),
    ...data,
  };
}

let readOpenPeriods: SpyInstance<
  typeof InstanceHealthFindingPeriodService.readOpenPeriods
>;
let openPeriodSpy: SpyInstance<
  typeof InstanceHealthFindingPeriodService.openPeriod
>;
let markSeen: SpyInstance<typeof InstanceHealthFindingPeriodService.markSeen>;
let markNotSeen: SpyInstance<
  typeof InstanceHealthFindingPeriodService.markNotSeen
>;
let recordRun: SpyInstance<typeof InstanceHealthCheckRunService.recordRun>;

beforeEach(() => {
  readOpenPeriods = jest
    .spyOn(InstanceHealthFindingPeriodService, "readOpenPeriods")
    .mockResolvedValue([]);
  openPeriodSpy = jest
    .spyOn(InstanceHealthFindingPeriodService, "openPeriod")
    .mockResolvedValue(true);
  markSeen = jest
    .spyOn(InstanceHealthFindingPeriodService, "markSeen")
    .mockResolvedValue(undefined);
  markNotSeen = jest
    .spyOn(InstanceHealthFindingPeriodService, "markNotSeen")
    .mockResolvedValue(undefined);
  recordRun = jest
    .spyOn(InstanceHealthCheckRunService, "recordRun")
    .mockResolvedValue(undefined);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("recordInstallationHealthCheck", () => {
  test("opens, sees again, clears and closes, and keeps the check with its counts", async () => {
    readOpenPeriods.mockResolvedValue([
      openPeriod({ findingKey: "clickhouse-disk", checkCount: 3 }),
      // Not seen by the check before: this one closes it.
      openPeriod({
        findingKey: "queue-backlog",
        clearCheckCount: 1,
        clearedAt: new Date("2026-12-04T02:55:00.000Z"),
        checkCount: 4,
      }),
      // Seen until now: this is its first clear check.
      openPeriod({
        findingKey: "valkey-memory-queue",
        level: InstallationHealthLevel.Warn,
      }),
    ]);

    const recorded: InstallationHealthRecordedCheck =
      await recordInstallationHealthCheck(
        answer([
          finding("clickhouse-disk"),
          finding("setup-email", InstallationHealthLevel.Warn),
        ]),
      );

    const checkedAt: Date = new Date(CHECKED_AT);

    expect(openPeriodSpy).toHaveBeenCalledTimes(1);
    expect(openPeriodSpy).toHaveBeenCalledWith({
      findingKey: "setup-email",
      kind: "setup-email",
      finding: finding("setup-email", InstallationHealthLevel.Warn),
      checkedAt: checkedAt,
    });
    expect(markSeen).toHaveBeenCalledWith({
      id: "period-clickhouse-disk",
      finding: finding("clickhouse-disk"),
      level: InstallationHealthLevel.Fix,
      isWorse: false,
      checkedAt: checkedAt,
    });
    expect(markNotSeen).toHaveBeenCalledWith({
      id: "period-queue-backlog",
      clearCheckCount: 2,
      clearedAt: new Date("2026-12-04T02:55:00.000Z"),
      isClosed: true,
    });
    expect(markNotSeen).toHaveBeenCalledWith({
      id: "period-valkey-memory-queue",
      clearCheckCount: 1,
      clearedAt: checkedAt,
      isClosed: false,
    });
    expect(recordRun).toHaveBeenCalledWith({
      checkedAt: checkedAt,
      fixCount: 1,
      warnCount: 1,
      isComplete: true,
    });

    expect(recorded.isComplete).toBe(true);
    expect(recorded.opened).toEqual([
      {
        findingKey: "setup-email",
        kind: "setup-email",
        level: InstallationHealthLevel.Warn,
        openedAt: checkedAt,
        closedAt: null,
        checkCount: 1,
        finding: finding("setup-email", InstallationHealthLevel.Warn),
      },
    ]);
    // Closed at its first clear check, with what it said when last seen.
    expect(recorded.closed).toEqual([
      {
        findingKey: "queue-backlog",
        kind: InstallationHealthFindingId.QueueBacklog,
        level: InstallationHealthLevel.Fix,
        openedAt: new Date("2026-12-04T02:10:00.000Z"),
        closedAt: new Date("2026-12-04T02:55:00.000Z"),
        checkCount: 4,
        finding: finding("queue-backlog"),
      },
    ]);
    // Open after it: the new one, the one seen again, and the one clearing.
    expect(
      recorded.open.map((open: { findingKey: string; checkCount: number }) => {
        return [open.findingKey, open.checkCount];
      }),
    ).toEqual([
      ["setup-email", 1],
      ["clickhouse-disk", 4],
      ["valkey-memory-queue", 1],
    ]);
  });

  test("a period another writer opened first is theirs: not told as opened twice", async () => {
    openPeriodSpy.mockResolvedValue(false);

    const recorded: InstallationHealthRecordedCheck =
      await recordInstallationHealthCheck(answer([finding("clickhouse-disk")]));

    expect(recorded.opened).toEqual([]);
    expect(recorded.open).toEqual([]);
    // The check itself is still kept.
    expect(recordRun).toHaveBeenCalledTimes(1);
  });

  test("a check that could not run everything is kept as one, and closes nothing", async () => {
    readOpenPeriods.mockResolvedValue([
      openPeriod({
        findingKey: "clickhouse-too-many-parts",
        clearCheckCount: 1,
        clearedAt: new Date("2026-12-04T02:55:00.000Z"),
      }),
    ]);

    const recorded: InstallationHealthRecordedCheck =
      await recordInstallationHealthCheck(
        answer([finding(InstallationHealthFindingId.Clickhouse)]),
      );

    expect(recorded.isComplete).toBe(false);
    expect(recorded.closed).toEqual([]);
    expect(markNotSeen).toHaveBeenCalledWith({
      id: "period-clickhouse-too-many-parts",
      clearCheckCount: 1,
      clearedAt: new Date("2026-12-04T02:55:00.000Z"),
      isClosed: false,
    });
    expect(recordRun).toHaveBeenCalledWith(
      expect.objectContaining({ isComplete: false, fixCount: 1 }),
    );
  });

  test("a key longer than its column is kept by its start", async () => {
    const longKey: string = `setup-${"x".repeat(600)}`;

    await recordInstallationHealthCheck(answer([finding(longKey)]));

    const stored: string = (
      openPeriodSpy.mock.calls[0]?.[0] as { findingKey: string }
    ).findingKey;

    expect(stored).toHaveLength(500);
    expect(longKey.startsWith(stored)).toBe(true);
  });

  test("an answer with no time of its own is kept at now", async () => {
    const before: number = Date.now();

    const recorded: InstallationHealthRecordedCheck =
      await recordInstallationHealthCheck({
        ...answer([]),
        checkedAt: "not a time",
      });

    expect(recorded.checkedAt.getTime()).toBeGreaterThanOrEqual(before);
  });
});

describe("readInstallationHealthHistory", () => {
  test("reads the window's periods and checks, and counts its days in the reader's zone", async () => {
    const readPeriods: SpyInstance<
      typeof InstanceHealthFindingPeriodService.readPeriods
    > = jest
      .spyOn(InstanceHealthFindingPeriodService, "readPeriods")
      .mockResolvedValue([]);
    const readRuns: SpyInstance<typeof InstanceHealthCheckRunService.readRuns> =
      jest.spyOn(InstanceHealthCheckRunService, "readRuns").mockResolvedValue({
        samples: [
          {
            checkedAt: new Date("2026-12-03T22:30:00.000Z"),
            fixCount: 1,
            warnCount: 0,
            isComplete: true,
          },
          {
            checkedAt: new Date("2026-12-04T08:55:00.000Z"),
            fixCount: 0,
            warnCount: 0,
            isComplete: true,
          },
        ],
        firstCheckAt: new Date("2026-11-01T00:00:00.000Z"),
        lastCheckAt: new Date("2026-12-04T08:55:00.000Z"),
      });

    const now: Date = new Date("2026-12-04T09:00:00.000Z");
    const history: InstallationHealthHistoryAnswer =
      await readInstallationHealthHistory({
        days: "2",
        timezone: "Europe/Berlin",
        now: now,
      });

    // Berlin's 3 December began at 23:00 UTC on the 2nd.
    const from: Date = new Date("2026-12-02T23:00:00.000Z");

    expect(readPeriods).toHaveBeenCalledWith({
      from: from,
      limit: INSTALLATION_HEALTH_HISTORY_MAX_PERIODS,
    });
    expect(readRuns).toHaveBeenCalledWith({ from: from, to: now });
    expect(history).toMatchObject({
      from: from.toISOString(),
      to: now.toISOString(),
      timezone: "Europe/Berlin",
      firstCheckAt: "2026-11-01T00:00:00.000Z",
      lastCheckAt: "2026-12-04T08:55:00.000Z",
      isRecording: true,
    });
    expect(
      history.days.map(
        (day: { startsAt: string; scorePercent: number | null }) => {
          return [day.startsAt, day.scorePercent];
        },
      ),
    ).toEqual([
      // 22:30 UTC on the 3rd is 23:30 in Berlin: still the 3rd there.
      ["2026-12-02T23:00:00.000Z", 0],
      ["2026-12-03T23:00:00.000Z", 100],
    ]);
    expect(history.gaps).toEqual([
      { from: from.toISOString(), to: "2026-12-03T22:30:00.000Z" },
      { from: "2026-12-03T22:30:00.000Z", to: "2026-12-04T08:55:00.000Z" },
    ]);
  });

  test("before the first check: nothing recorded, and not recording", async () => {
    jest
      .spyOn(InstanceHealthFindingPeriodService, "readPeriods")
      .mockResolvedValue([]);
    jest.spyOn(InstanceHealthCheckRunService, "readRuns").mockResolvedValue({
      samples: [],
      firstCheckAt: null,
      lastCheckAt: null,
    });

    const history: InstallationHealthHistoryAnswer =
      await readInstallationHealthHistory({
        days: undefined,
        timezone: "not a zone",
        now: new Date("2026-12-04T09:00:00.000Z"),
      });

    expect(history.timezone).toBe("UTC");
    expect(history.days).toHaveLength(30);
    expect(history.firstCheckAt).toBeNull();
    expect(history.isRecording).toBe(false);
    expect(history.gaps).toEqual([]);
  });
});

describe("pruneInstallationHealthHistory", () => {
  test("drops the periods and the checks older than the record keeps", async () => {
    jest
      .spyOn(InstanceHealthFindingPeriodService, "pruneOldPeriods")
      .mockResolvedValue(3);
    jest
      .spyOn(InstanceHealthCheckRunService, "pruneOldRuns")
      .mockResolvedValue(288);

    expect(await pruneInstallationHealthHistory()).toEqual({
      periods: 3,
      checks: 288,
    });
  });
});
