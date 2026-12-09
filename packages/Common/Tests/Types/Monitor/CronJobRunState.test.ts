import CronJobRunState, {
  CronJobPingEvent,
  CronJobRunResult,
  CronJobRunStateUtil,
} from "../../../Types/Monitor/CronJobMonitor/CronJobRunState";

const at: (iso: string) => Date = (iso: string): Date => {
  return new Date(iso);
};

describe("CronJobRunState", () => {
  describe("parsePingEvent", () => {
    test.each([
      ["start", CronJobPingEvent.Start],
      ["SUCCESS", CronJobPingEvent.Success],
      [" fail ", CronJobPingEvent.Fail],
    ])("reads %p", (value: string, expected: CronJobPingEvent) => {
      expect(CronJobRunStateUtil.parsePingEvent(value)).toBe(expected);
    });

    test.each([["finish"], [""], [undefined], [3]])(
      "rejects %p",
      (value: unknown) => {
        expect(CronJobRunStateUtil.parsePingEvent(value)).toBeNull();
      },
    );
  });

  describe("parseExitCode", () => {
    test.each([
      ["0", 0],
      ["2", 2],
      [" -1 ", -1],
      [137, 137],
    ])("reads %p", (value: unknown, expected: number) => {
      expect(CronJobRunStateUtil.parseExitCode(value)).toBe(expected);
    });

    test.each([["abc"], ["1.5"], [""], [undefined], [1.5]])(
      "ignores %p",
      (value: unknown) => {
        expect(CronJobRunStateUtil.parseExitCode(value)).toBeUndefined();
      },
    );
  });

  describe("applyPing", () => {
    test("a start marks the run as running", () => {
      const state: CronJobRunState = CronJobRunStateUtil.applyPing({
        state: undefined,
        event: CronJobPingEvent.Start,
        receivedAt: at("2026-01-01T03:00:00Z"),
      });

      expect(state).toEqual({
        lastStartedAt: "2026-01-01T03:00:00.000Z",
        isRunning: true,
      });
    });

    test("a success after a start records the duration", () => {
      const started: CronJobRunState = CronJobRunStateUtil.applyPing({
        state: undefined,
        event: CronJobPingEvent.Start,
        receivedAt: at("2026-01-01T03:00:00Z"),
      });

      const finished: CronJobRunState = CronJobRunStateUtil.applyPing({
        state: started,
        event: CronJobPingEvent.Success,
        receivedAt: at("2026-01-01T03:12:30Z"),
        exitCode: 0,
      });

      expect(finished).toEqual({
        lastStartedAt: "2026-01-01T03:00:00.000Z",
        lastFinishedAt: "2026-01-01T03:12:30.000Z",
        lastResult: CronJobRunResult.Success,
        lastExitCode: 0,
        lastDurationInSeconds: 750,
        isRunning: false,
      });
    });

    test("a success without a start is a run of unknown duration", () => {
      const state: CronJobRunState = CronJobRunStateUtil.applyPing({
        state: undefined,
        event: CronJobPingEvent.Success,
        receivedAt: at("2026-01-01T03:00:00Z"),
      });

      expect(state.lastResult).toBe(CronJobRunResult.Success);
      expect(state.lastDurationInSeconds).toBeUndefined();
      expect(state.isRunning).toBe(false);
    });

    test("a second success does not reuse the previous run's start", () => {
      const first: CronJobRunState = CronJobRunStateUtil.applyPing({
        state: {
          lastStartedAt: "2026-01-01T03:00:00.000Z",
          isRunning: true,
        },
        event: CronJobPingEvent.Success,
        receivedAt: at("2026-01-01T03:01:00Z"),
      });

      const second: CronJobRunState = CronJobRunStateUtil.applyPing({
        state: first,
        event: CronJobPingEvent.Success,
        receivedAt: at("2026-01-01T04:00:00Z"),
      });

      expect(second.lastDurationInSeconds).toBeUndefined();
    });

    test("a fail ping fails the run", () => {
      expect(
        CronJobRunStateUtil.applyPing({
          state: undefined,
          event: CronJobPingEvent.Fail,
          receivedAt: at("2026-01-01T03:00:00Z"),
        }).lastResult,
      ).toBe(CronJobRunResult.Fail);
    });

    test("a non-zero exit code on a success ping fails the run", () => {
      const state: CronJobRunState = CronJobRunStateUtil.applyPing({
        state: undefined,
        event: CronJobPingEvent.Success,
        receivedAt: at("2026-01-01T03:00:00Z"),
        exitCode: 2,
      });

      expect(state.lastResult).toBe(CronJobRunResult.Fail);
      expect(state.lastExitCode).toBe(2);
    });

    test("a new start while running replaces the run (last start wins)", () => {
      const state: CronJobRunState = CronJobRunStateUtil.applyPing({
        state: {
          lastStartedAt: "2026-01-01T03:00:00.000Z",
          isRunning: true,
        },
        event: CronJobPingEvent.Start,
        receivedAt: at("2026-01-01T04:00:00Z"),
      });

      expect(state.lastStartedAt).toBe("2026-01-01T04:00:00.000Z");
      expect(state.isRunning).toBe(true);
    });

    test("a start keeps the previous run's result", () => {
      const state: CronJobRunState = CronJobRunStateUtil.applyPing({
        state: {
          lastFinishedAt: "2026-01-01T03:00:00.000Z",
          lastResult: CronJobRunResult.Fail,
          lastExitCode: 1,
          isRunning: false,
        },
        event: CronJobPingEvent.Start,
        receivedAt: at("2026-01-01T04:00:00Z"),
      });

      expect(state.lastResult).toBe(CronJobRunResult.Fail);
    });

    describe("a ping no later than the last one heard", () => {
      const finished: CronJobRunState = CronJobRunStateUtil.applyPing({
        state: {
          lastStartedAt: "2026-01-01T03:00:00.000Z",
          isRunning: true,
        },
        event: CronJobPingEvent.Success,
        receivedAt: at("2026-01-01T03:02:00Z"),
      });

      test("the same success tried again keeps the run's duration", () => {
        const retried: CronJobRunState = CronJobRunStateUtil.applyPing({
          state: finished,
          event: CronJobPingEvent.Success,
          receivedAt: at("2026-01-01T03:02:00Z"),
        });

        expect(finished.lastDurationInSeconds).toBe(120);
        expect(retried).toBe(finished);
      });

      test("a start that arrives after its run finished is ignored", () => {
        const lateStart: CronJobRunState = CronJobRunStateUtil.applyPing({
          state: finished,
          event: CronJobPingEvent.Start,
          receivedAt: at("2026-01-01T03:00:00Z"),
        });

        expect(lateStart).toBe(finished);
        expect(lateStart.isRunning).toBe(false);
      });

      test("an older fail does not overwrite a newer success", () => {
        expect(
          CronJobRunStateUtil.applyPing({
            state: finished,
            event: CronJobPingEvent.Fail,
            receivedAt: at("2026-01-01T03:01:00Z"),
            exitCode: 1,
          }),
        ).toBe(finished);
      });

      test("a later ping still applies", () => {
        const next: CronJobRunState = CronJobRunStateUtil.applyPing({
          state: finished,
          event: CronJobPingEvent.Start,
          receivedAt: at("2026-01-01T04:00:00Z"),
        });

        expect(next).not.toBe(finished);
        expect(next.isRunning).toBe(true);
        expect(next.lastStartedAt).toBe("2026-01-01T04:00:00.000Z");
      });
    });
  });

  test("getLastHeardAt is the later of start and finish", () => {
    expect(
      CronJobRunStateUtil.getLastHeardAt({
        lastStartedAt: "2026-01-01T04:00:00.000Z",
        lastFinishedAt: "2026-01-01T03:10:00.000Z",
        isRunning: true,
      })?.toISOString(),
    ).toBe("2026-01-01T04:00:00.000Z");
    expect(CronJobRunStateUtil.getLastHeardAt(undefined)).toBeNull();
  });

  test("round-trips through JSON and drops junk", () => {
    const state: CronJobRunState = {
      lastStartedAt: "2026-01-01T03:00:00.000Z",
      lastFinishedAt: "2026-01-01T03:01:00.000Z",
      lastResult: CronJobRunResult.Success,
      lastExitCode: 0,
      lastDurationInSeconds: 60,
      isRunning: false,
    };

    expect(
      CronJobRunStateUtil.fromJSON(CronJobRunStateUtil.toJSON(state)),
    ).toEqual(state);
    expect(
      CronJobRunStateUtil.fromJSON({ lastResult: "maybe", isRunning: "yes" }),
    ).toEqual(CronJobRunStateUtil.getEmpty());
    expect(CronJobRunStateUtil.fromJSON(null)).toEqual(
      CronJobRunStateUtil.getEmpty(),
    );
  });
});
