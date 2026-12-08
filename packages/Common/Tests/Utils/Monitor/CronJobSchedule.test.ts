import CronJobRunState, {
  CronJobPingEvent,
  CronJobRunResult,
  CronJobRunStateUtil,
} from "../../../Types/Monitor/CronJobMonitor/CronJobRunState";
import MonitorStepCronJobMonitor from "../../../Types/Monitor/MonitorStepCronJobMonitor";
import Timezone from "../../../Types/Timezone";
import CronJobSchedule from "../../../Utils/Monitor/CronJobSchedule";

const at: (iso: string) => Date = (iso: string): Date => {
  return new Date(iso);
};

// Every day at 03:00, five minutes of grace, at most 30 minutes long.
const nightly: MonitorStepCronJobMonitor = {
  schedule: "0 3 * * *",
  timezone: Timezone.UTC,
  gracePeriodInMinutes: 5,
  maxDurationInMinutes: 30,
};

const createdAt: Date = at("2026-01-01T00:00:00Z");

describe("CronJobSchedule", () => {
  describe("getNextExpectedRunAt", () => {
    test("reads the schedule in UTC", () => {
      expect(
        CronJobSchedule.getNextExpectedRunAt(
          nightly,
          at("2026-01-01T03:00:00Z"),
        )?.toISOString(),
      ).toBe("2026-01-02T03:00:00.000Z");
    });

    test("reads the schedule on the timezone's wall clock", () => {
      // 03:00 in Paris is 02:00 UTC in winter...
      expect(
        CronJobSchedule.getNextExpectedRunAt(
          { ...nightly, timezone: Timezone.EuropeParis },
          at("2026-01-10T00:00:00Z"),
        )?.toISOString(),
      ).toBe("2026-01-10T02:00:00.000Z");

      // ...and 01:00 UTC in summer.
      expect(
        CronJobSchedule.getNextExpectedRunAt(
          { ...nightly, timezone: Timezone.EuropeParis },
          at("2026-07-10T00:00:00Z"),
        )?.toISOString(),
      ).toBe("2026-07-10T01:00:00.000Z");
    });

    test("returns null for a schedule it cannot read", () => {
      expect(
        CronJobSchedule.getNextExpectedRunAt(
          { ...nightly, schedule: "nope" },
          createdAt,
        ),
      ).toBeNull();
    });
  });

  describe("getMissedRunAt", () => {
    test("never heard from: not missed within the grace period", () => {
      expect(
        CronJobSchedule.getMissedRunAt({
          state: undefined,
          config: nightly,
          now: at("2026-01-01T03:05:00Z"),
          monitorCreatedAt: createdAt,
        }),
      ).toBeNull();
    });

    test("never heard from: missed once the grace period is over", () => {
      expect(
        CronJobSchedule.getMissedRunAt({
          state: undefined,
          config: nightly,
          now: at("2026-01-01T03:05:01Z"),
          monitorCreatedAt: createdAt,
        })?.toISOString(),
      ).toBe("2026-01-01T03:00:00.000Z");
    });

    test("scheduled times before the monitor existed do not count", () => {
      expect(
        CronJobSchedule.getMissedRunAt({
          state: undefined,
          config: nightly,
          now: at("2026-01-01T04:00:00Z"),
          monitorCreatedAt: at("2026-01-01T03:30:00Z"),
        }),
      ).toBeNull();
    });

    test("a run on time is not missed until the next scheduled time passes", () => {
      const state: any = {
        lastFinishedAt: "2026-01-01T03:01:00.000Z",
        lastResult: CronJobRunResult.Success,
        isRunning: false,
      };

      expect(
        CronJobSchedule.getMissedRunAt({
          state,
          config: nightly,
          now: at("2026-01-02T03:04:00Z"),
          monitorCreatedAt: createdAt,
        }),
      ).toBeNull();

      expect(
        CronJobSchedule.getMissedRunAt({
          state,
          config: nightly,
          now: at("2026-01-02T03:06:00Z"),
          monitorCreatedAt: createdAt,
        })?.toISOString(),
      ).toBe("2026-01-02T03:00:00.000Z");
    });

    test("a ping slightly early counts for its scheduled time", () => {
      expect(
        CronJobSchedule.getMissedRunAt({
          state: {
            lastFinishedAt: "2026-01-01T02:59:50.000Z",
            isRunning: false,
          },
          config: nightly,
          now: at("2026-01-01T03:30:00Z"),
          monitorCreatedAt: createdAt,
        }),
      ).toBeNull();
    });

    test("a start ping counts as hearing from the job", () => {
      expect(
        CronJobSchedule.getMissedRunAt({
          state: {
            lastStartedAt: "2026-01-01T03:00:10.000Z",
            isRunning: true,
          },
          config: nightly,
          now: at("2026-01-01T03:20:00Z"),
          monitorCreatedAt: createdAt,
        }),
      ).toBeNull();
    });

    describe("a run still going at its next scheduled time", () => {
      // Started at 03:00 and still going at 03:06 the next day.
      const running: { lastStartedAt: string; isRunning: true } = {
        lastStartedAt: "2026-01-01T03:00:10.000Z",
        isRunning: true,
      };

      test("is not missed when a max duration catches it instead", () => {
        expect(
          CronJobSchedule.getMissedRunAt({
            state: running,
            config: nightly,
            now: at("2026-01-02T03:06:00Z"),
            monitorCreatedAt: createdAt,
          }),
        ).toBeNull();
      });

      test("is missed without a max duration, the only way a hung run shows", () => {
        expect(
          CronJobSchedule.getMissedRunAt({
            state: running,
            config: { ...nightly, maxDurationInMinutes: undefined },
            now: at("2026-01-02T03:06:00Z"),
            monitorCreatedAt: createdAt,
          })?.toISOString(),
        ).toBe("2026-01-02T03:00:00.000Z");
      });

      test("a finished run is judged as before", () => {
        expect(
          CronJobSchedule.getMissedRunAt({
            state: {
              lastStartedAt: "2026-01-01T03:00:10.000Z",
              lastFinishedAt: "2026-01-01T03:10:00.000Z",
              lastResult: CronJobRunResult.Success,
              isRunning: false,
            },
            config: nightly,
            now: at("2026-01-02T03:06:00Z"),
            monitorCreatedAt: createdAt,
          })?.toISOString(),
        ).toBe("2026-01-02T03:00:00.000Z");
      });
    });

    test("no grace period means late the moment the time passes", () => {
      expect(
        CronJobSchedule.getMissedRunAt({
          state: undefined,
          config: { ...nightly, gracePeriodInMinutes: 0 },
          now: at("2026-01-01T03:00:01Z"),
          monitorCreatedAt: createdAt,
        })?.toISOString(),
      ).toBe("2026-01-01T03:00:00.000Z");
    });
  });

  describe("getTooLongDurationInSeconds", () => {
    test("a run still going past the max duration is too long", () => {
      expect(
        CronJobSchedule.getTooLongDurationInSeconds({
          state: {
            lastStartedAt: "2026-01-01T03:00:00.000Z",
            isRunning: true,
          },
          config: nightly,
          now: at("2026-01-01T03:31:00Z"),
        }),
      ).toBe(31 * 60);
    });

    test("a run still going within the max duration is fine", () => {
      expect(
        CronJobSchedule.getTooLongDurationInSeconds({
          state: {
            lastStartedAt: "2026-01-01T03:00:00.000Z",
            isRunning: true,
          },
          config: nightly,
          now: at("2026-01-01T03:30:00Z"),
        }),
      ).toBeNull();
    });

    test("a finished run that took too long counts after it ends", () => {
      expect(
        CronJobSchedule.getTooLongDurationInSeconds({
          state: { lastDurationInSeconds: 45 * 60, isRunning: false },
          config: nightly,
          now: at("2026-01-01T05:00:00Z"),
        }),
      ).toBe(45 * 60);
    });

    test("a run that took too long counts until the next run finishes in time", () => {
      const ping: (
        state: CronJobRunState,
        event: CronJobPingEvent,
        iso: string,
      ) => CronJobRunState = (
        state: CronJobRunState,
        event: CronJobPingEvent,
        iso: string,
      ): CronJobRunState => {
        return CronJobRunStateUtil.applyPing({
          state: state,
          event: event,
          receivedAt: at(iso),
        });
      };

      // A run overruns: 45 minutes, over the 30 minute max.
      const overran: CronJobRunState = ping(
        ping(
          CronJobRunStateUtil.getEmpty(),
          CronJobPingEvent.Start,
          "2026-01-01T03:00:00Z",
        ),
        CronJobPingEvent.Success,
        "2026-01-01T03:45:00Z",
      );

      expect(
        CronJobSchedule.getTooLongRun({
          state: overran,
          config: nightly,
          now: at("2026-01-01T04:00:00Z"),
        }),
      ).toEqual({ durationInSeconds: 45 * 60, isOngoing: false });

      // The next run starts: still too long, by the previous run.
      const nextStarted: CronJobRunState = ping(
        overran,
        CronJobPingEvent.Start,
        "2026-01-02T03:00:00Z",
      );

      expect(
        CronJobSchedule.getTooLongRun({
          state: nextStarted,
          config: nightly,
          now: at("2026-01-02T03:10:00Z"),
        }),
      ).toEqual({ durationInSeconds: 45 * 60, isOngoing: false });

      // It overruns too while still going: its own elapsed time counts.
      expect(
        CronJobSchedule.getTooLongRun({
          state: nextStarted,
          config: nightly,
          now: at("2026-01-02T03:40:00Z"),
        }),
      ).toEqual({ durationInSeconds: 40 * 60, isOngoing: true });

      // It finishes within the max: clear.
      const nextFinished: CronJobRunState = ping(
        nextStarted,
        CronJobPingEvent.Success,
        "2026-01-02T03:20:00Z",
      );

      expect(
        CronJobSchedule.getTooLongDurationInSeconds({
          state: nextFinished,
          config: nightly,
          now: at("2026-01-02T03:30:00Z"),
        }),
      ).toBeNull();
    });

    test("without start pings no run is too long", () => {
      const finished: CronJobRunState = CronJobRunStateUtil.applyPing({
        state: undefined,
        event: CronJobPingEvent.Success,
        receivedAt: at("2026-01-01T03:45:00Z"),
      });

      expect(
        CronJobSchedule.getTooLongRun({
          state: finished,
          config: nightly,
          now: at("2026-01-01T04:00:00Z"),
        }),
      ).toBeNull();
    });

    test("without a max duration nothing is too long", () => {
      expect(
        CronJobSchedule.getTooLongDurationInSeconds({
          state: {
            lastStartedAt: "2026-01-01T03:00:00.000Z",
            isRunning: true,
          },
          config: { ...nightly, maxDurationInMinutes: undefined },
          now: at("2026-01-02T03:00:00Z"),
        }),
      ).toBeNull();
    });
  });

  test("isLastRunFailed reads the last result", () => {
    expect(
      CronJobSchedule.isLastRunFailed({
        lastResult: CronJobRunResult.Fail,
        isRunning: false,
      }),
    ).toBe(true);
    expect(
      CronJobSchedule.isLastRunFailed({
        lastResult: CronJobRunResult.Success,
        isRunning: false,
      }),
    ).toBe(false);
    expect(CronJobSchedule.isLastRunFailed(undefined)).toBe(false);
  });
});
