import CronJobCriteria from "../../../../../Server/Utils/Monitor/Criteria/CronJobCriteria";
import {
  CheckOn,
  CriteriaFilter,
  FilterType,
} from "../../../../../Types/Monitor/CriteriaFilter";
import CronJobRunState, {
  CronJobRunResult,
} from "../../../../../Types/Monitor/CronJobMonitor/CronJobRunState";
import MonitorStepCronJobMonitor from "../../../../../Types/Monitor/MonitorStepCronJobMonitor";
import Timezone from "../../../../../Types/Timezone";
import ObjectID from "../../../../../Types/ObjectID";

const NOW: Date = new Date("2026-01-01T12:00:00.000Z");
const CREATED: Date = new Date("2025-12-01T00:00:00.000Z");

// Hourly at :00, 5 minutes of grace, 10 minutes at most.
const CONFIG: MonitorStepCronJobMonitor = {
  schedule: "0 * * * *",
  timezone: Timezone.UTC,
  gracePeriodInMinutes: 5,
  maxDurationInMinutes: 10,
};

async function check(
  checkOn: CheckOn,
  filterType: FilterType,
  state: CronJobRunState | undefined,
  config: MonitorStepCronJobMonitor = CONFIG,
): Promise<string | null> {
  const filter: CriteriaFilter = {
    checkOn: checkOn,
    filterType: filterType,
    value: undefined,
  };

  return CronJobCriteria.isMonitorInstanceCriteriaFilterMet({
    dataToProcess: {
      monitorId: new ObjectID("100000000000000000000001"),
      cronJobRunState: state,
    } as any,
    criteriaFilter: filter,
    cronJobMonitor: config,
    monitorCreatedAt: CREATED,
  });
}

describe("CronJobCriteria", () => {
  beforeEach(() => {
    jest.useFakeTimers().setSystemTime(NOW);
  });

  afterEach(() => {
    jest.useRealTimers();
  });

  describe("Cron Job Run Missed", () => {
    // The 11:00 run was heard from; the next, 12:00, is not yet past its grace.
    const heard: CronJobRunState = {
      lastStartedAt: "2026-01-01T11:00:10.000Z",
      lastFinishedAt: "2026-01-01T11:00:40.000Z",
      lastResult: CronJobRunResult.Success,
      isRunning: false,
    };

    test("True says which run was missed", async () => {
      const state: CronJobRunState = {
        ...heard,
        lastStartedAt: "2026-01-01T09:00:10.000Z",
        lastFinishedAt: "2026-01-01T09:00:40.000Z",
      };

      expect(
        await check(CheckOn.CronJobRunMissed, FilterType.True, state),
      ).toBe("Run expected at 2026-01-01 10:00 UTC was not received");
      expect(
        await check(CheckOn.CronJobRunMissed, FilterType.False, state),
      ).toBeNull();
    });

    test("False is met while the job keeps its schedule", async () => {
      expect(
        await check(CheckOn.CronJobRunMissed, FilterType.True, heard),
      ).toBeNull();
      expect(
        await check(CheckOn.CronJobRunMissed, FilterType.False, heard),
      ).not.toBeNull();
    });

    // Started at 10:00 and still going at noon: the 11:00 and 12:00 slots passed.
    const running: CronJobRunState = {
      lastStartedAt: "2026-01-01T10:00:10.000Z",
      isRunning: true,
    };

    test("a run still going is not missed; Too Long reports it", async () => {
      expect(
        await check(CheckOn.CronJobRunMissed, FilterType.True, running),
      ).toBeNull();
      expect(
        await check(CheckOn.CronJobRunTooLong, FilterType.True, running),
      ).not.toBeNull();
    });

    test("without a max duration, a run still going misses the next slot", async () => {
      expect(
        await check(CheckOn.CronJobRunMissed, FilterType.True, running, {
          ...CONFIG,
          maxDurationInMinutes: undefined,
        }),
      ).toBe("Run expected at 2026-01-01 11:00 UTC was not received");
    });
  });

  describe("Cron Job Run Failed", () => {
    const failed: CronJobRunState = {
      lastFinishedAt: "2026-01-01T11:00:40.000Z",
      lastResult: CronJobRunResult.Fail,
      lastExitCode: 2,
      isRunning: false,
    };

    test("True names the exit code", async () => {
      expect(
        await check(CheckOn.CronJobRunFailed, FilterType.True, failed),
      ).toBe("Last run failed with exit code 2");
      expect(
        await check(CheckOn.CronJobRunFailed, FilterType.False, failed),
      ).toBeNull();
    });

    test("False is met after a good run", async () => {
      const good: CronJobRunState = {
        ...failed,
        lastResult: CronJobRunResult.Success,
        lastExitCode: 0,
      };

      expect(
        await check(CheckOn.CronJobRunFailed, FilterType.True, good),
      ).toBeNull();
      expect(
        await check(CheckOn.CronJobRunFailed, FilterType.False, good),
      ).not.toBeNull();
    });
  });

  describe("Cron Job Run Too Long", () => {
    test("a run still going past the maximum", async () => {
      const running: CronJobRunState = {
        lastStartedAt: "2026-01-01T11:47:00.000Z",
        isRunning: true,
      };

      expect(
        await check(CheckOn.CronJobRunTooLong, FilterType.True, running),
      ).toBe("Run has been going for 13 min, over the 10 min maximum");
      expect(
        await check(CheckOn.CronJobRunTooLong, FilterType.False, running),
      ).toBeNull();
    });

    test("the next run within the maximum so far: the last one took too long", async () => {
      const nextRunning: CronJobRunState = {
        lastStartedAt: "2026-01-01T11:55:00.000Z",
        lastFinishedAt: "2026-01-01T11:14:00.000Z",
        lastResult: CronJobRunResult.Success,
        lastDurationInSeconds: 14 * 60,
        isRunning: true,
      };

      expect(
        await check(CheckOn.CronJobRunTooLong, FilterType.True, nextRunning),
      ).toBe("Run took 14 min, over the 10 min maximum");
      expect(
        await check(CheckOn.CronJobRunTooLong, FilterType.False, nextRunning),
      ).toBeNull();
    });

    test("a run within the maximum", async () => {
      const quick: CronJobRunState = {
        lastStartedAt: "2026-01-01T11:55:00.000Z",
        isRunning: true,
      };

      expect(
        await check(CheckOn.CronJobRunTooLong, FilterType.True, quick),
      ).toBeNull();
      expect(
        await check(CheckOn.CronJobRunTooLong, FilterType.False, quick),
      ).not.toBeNull();
    });
  });

  test("another check is none of its business", async () => {
    expect(
      await check(CheckOn.IsOnline, FilterType.True, undefined),
    ).toBeNull();
  });
});
