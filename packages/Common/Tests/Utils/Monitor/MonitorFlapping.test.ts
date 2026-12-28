import ObjectID from "../../../Types/ObjectID";
import {
  DEFAULT_MONITOR_FLAPPING_TRANSITIONS,
  DEFAULT_MONITOR_FLAPPING_WINDOW_MINUTES,
  MonitorFlappingResult,
  detectMonitorFlapping,
} from "../../../Utils/Monitor/MonitorFlapping";
import { describe, expect, test } from "@jest/globals";

const NOW: Date = new Date("2026-06-01T12:00:00.000Z");

const minutesAgo: (minutes: number) => Date = (minutes: number): Date => {
  return new Date(NOW.getTime() - minutes * 60 * 1000);
};

describe("MonitorFlapping", () => {
  const operationalId: ObjectID = new ObjectID(
    "00000000-0000-0000-0000-000000000001",
  );
  const offlineId: ObjectID = new ObjectID(
    "00000000-0000-0000-0000-000000000002",
  );

  test("returns not flapping for empty or single-row history", () => {
    expect(detectMonitorFlapping({ rows: [], now: NOW })).toEqual({
      isFlapping: false,
      transitionCount: 0,
      mayHaveMoreTransitions: false,
      windowMinutes: DEFAULT_MONITOR_FLAPPING_WINDOW_MINUTES,
      thresholdTransitions: DEFAULT_MONITOR_FLAPPING_TRANSITIONS,
      lastTransitionAt: undefined,
    });

    expect(
      detectMonitorFlapping({
        rows: [{ monitorStatusId: operationalId, startsAt: minutesAgo(5) }],
        now: NOW,
      }),
    ).toEqual({
      isFlapping: false,
      transitionCount: 0,
      mayHaveMoreTransitions: false,
      windowMinutes: 30,
      thresholdTransitions: 4,
      lastTransitionAt: undefined,
    });
  });

  test("detects flapping when transitions within window reach threshold (newest-first input)", () => {
    const result: MonitorFlappingResult = detectMonitorFlapping({
      now: NOW,
      rows: [
        // Newest-first, as returned by MonitorStatusTimeline queries
        { monitorStatusId: operationalId, startsAt: minutesAgo(2) },
        { monitorStatusId: offlineId, startsAt: minutesAgo(8) },
        { monitorStatusId: operationalId, startsAt: minutesAgo(14) },
        { monitorStatusId: offlineId, startsAt: minutesAgo(20) },
        { monitorStatusId: operationalId, startsAt: minutesAgo(120) },
      ],
    });

    expect(result.isFlapping).toBe(true);
    expect(result.transitionCount).toBe(4);
    expect(result.lastTransitionAt).toEqual(minutesAgo(2));
  });

  test("does not mark flapping when fewer transitions occurred in window", () => {
    const result: MonitorFlappingResult = detectMonitorFlapping({
      now: NOW,
      rows: [
        { monitorStatusId: operationalId, startsAt: minutesAgo(3) },
        { monitorStatusId: offlineId, startsAt: minutesAgo(10) },
        { monitorStatusId: operationalId, startsAt: minutesAgo(120) },
      ],
    });

    expect(result.isFlapping).toBe(false);
    expect(result.transitionCount).toBe(2);
    expect(result.lastTransitionAt).toEqual(minutesAgo(3));
  });

  test("ignores transitions outside the lookback window", () => {
    const result: MonitorFlappingResult = detectMonitorFlapping({
      now: NOW,
      rows: [
        { monitorStatusId: operationalId, startsAt: minutesAgo(5) },
        { monitorStatusId: offlineId, startsAt: minutesAgo(12) },
        { monitorStatusId: operationalId, startsAt: minutesAgo(40) },
        { monitorStatusId: offlineId, startsAt: minutesAgo(45) },
        { monitorStatusId: operationalId, startsAt: minutesAgo(50) },
      ],
    });

    expect(result.isFlapping).toBe(false);
    expect(result.transitionCount).toBe(2);
  });

  test("ignores monitoring-off rows and collapses duplicate adjacent statuses", () => {
    const result: MonitorFlappingResult = detectMonitorFlapping({
      now: NOW,
      rows: [
        {
          monitorStatusId: operationalId,
          startsAt: minutesAgo(2),
          isMonitoringOff: false,
        },
        {
          monitorStatusId: operationalId,
          startsAt: minutesAgo(5),
          isMonitoringOff: true,
        },
        {
          monitorStatusId: operationalId,
          startsAt: minutesAgo(10),
          isMonitoringOff: false,
        },
        {
          monitorStatusId: operationalId,
          startsAt: minutesAgo(15),
          isMonitoringOff: true,
        },
        {
          monitorStatusId: operationalId,
          startsAt: minutesAgo(20),
          isMonitoringOff: false,
        },
      ],
    });

    expect(result.isFlapping).toBe(false);
    expect(result.transitionCount).toBe(0);
  });

  test("falls back to statusName when monitorStatusId is absent", () => {
    const result: MonitorFlappingResult = detectMonitorFlapping({
      now: NOW,
      thresholdTransitions: 3,
      windowMinutes: 20,
      rows: [
        { statusName: "Offline", startsAt: minutesAgo(1) },
        { statusName: "Operational", startsAt: minutesAgo(5) },
        { statusName: "Offline", startsAt: minutesAgo(10) },
        { statusName: "Operational", startsAt: minutesAgo(25) },
      ],
    });

    expect(result.isFlapping).toBe(true);
    expect(result.transitionCount).toBe(3);
  });

  /*
   * The monitor overview reads its newest 20 rows. Counting n changes takes
   * n + 1 rows, so 20 rows hold 19 changes at most, and a monitor that
   * changed status 50 times in 30 minutes was said to have changed 19 times
   * (#13529). Told the read's limit, the count says when it is only the
   * least there were.
   */
  describe("rows read with a limit (#13529)", () => {
    const ROW_LIMIT: number = 20;

    type Row = {
      monitorStatusId: ObjectID;
      startsAt: Date;
      isMonitoringOff?: boolean;
    };

    // `count` rows, newest first, the status changing every `everyMinutes`.
    const flappingRows: (data: {
      count: number;
      everyMinutes: number;
    }) => Array<Row> = (data: {
      count: number;
      everyMinutes: number;
    }): Array<Row> => {
      const rows: Array<Row> = [];

      for (let index: number = 0; index < data.count; index++) {
        rows.push({
          monitorStatusId: index % 2 === 0 ? offlineId : operationalId,
          startsAt: minutesAgo(1 + index * data.everyMinutes),
        });
      }

      return rows;
    };

    test("a read that fills its limit inside the window counts 19 changes, and says there may be more", () => {
      // The newest 20 of a status that changed every minute for an hour.
      const rows: Array<Row> = flappingRows({ count: 20, everyMinutes: 1 });

      const result: MonitorFlappingResult = detectMonitorFlapping({
        rows: rows,
        now: NOW,
        rowLimit: ROW_LIMIT,
      });

      expect(result.isFlapping).toBe(true);
      expect(result.transitionCount).toBe(19);
      expect(result.mayHaveMoreTransitions).toBe(true);
      expect(result.lastTransitionAt).toEqual(minutesAgo(1));
    });

    test("a read that fills its limit and reaches back past the window's start counts every change of the window, exactly", () => {
      // Every 2 minutes: the oldest of the 20 started 39 minutes ago.
      const rows: Array<Row> = flappingRows({ count: 20, everyMinutes: 2 });

      const result: MonitorFlappingResult = detectMonitorFlapping({
        rows: rows,
        now: NOW,
        rowLimit: ROW_LIMIT,
      });

      // The changes 1, 3, ..., 29 minutes ago: the status 31 minutes ago was read.
      expect(result.transitionCount).toBe(15);
      expect(result.isFlapping).toBe(true);
      expect(result.mayHaveMoreTransitions).toBe(false);
    });

    test("a read that did not fill its limit is the whole history: its count is exact, all of it in the window", () => {
      const rows: Array<Row> = flappingRows({ count: 19, everyMinutes: 1 });

      const result: MonitorFlappingResult = detectMonitorFlapping({
        rows: rows,
        now: NOW,
        rowLimit: ROW_LIMIT,
      });

      // The oldest row is the monitor's first status, not a change.
      expect(result.transitionCount).toBe(18);
      expect(result.mayHaveMoreTransitions).toBe(false);
    });

    test("a row that starts exactly at the window's start is in the window: its own start may have been a change", () => {
      const rows: Array<Row> = flappingRows({ count: 20, everyMinutes: 1 });
      rows[19]!.startsAt = minutesAgo(DEFAULT_MONITOR_FLAPPING_WINDOW_MINUTES);

      expect(
        detectMonitorFlapping({ rows: rows, now: NOW, rowLimit: ROW_LIMIT })
          .mayHaveMoreTransitions,
      ).toBe(true);

      rows[19]!.startsAt = new Date(
        minutesAgo(DEFAULT_MONITOR_FLAPPING_WINDOW_MINUTES).getTime() - 1,
      );

      expect(
        detectMonitorFlapping({ rows: rows, now: NOW, rowLimit: ROW_LIMIT })
          .mayHaveMoreTransitions,
      ).toBe(false);
    });

    test("an oldest row read from before the window with monitoring off does not show the status the window started in", () => {
      const rows: Array<Row> = flappingRows({ count: 19, everyMinutes: 1 });
      // Paused before the window: ignored, as every monitoring-off row is.
      rows.push({
        monitorStatusId: operationalId,
        startsAt: minutesAgo(45),
        isMonitoringOff: true,
      });

      const result: MonitorFlappingResult = detectMonitorFlapping({
        rows: rows,
        now: NOW,
        rowLimit: ROW_LIMIT,
      });

      expect(result.transitionCount).toBe(18);
      expect(result.mayHaveMoreTransitions).toBe(true);
    });

    test("left out, or not a count of rows, the limit leaves the rows the whole history, as before", () => {
      const rows: Array<Row> = flappingRows({ count: 20, everyMinutes: 1 });

      for (const rowLimit of [undefined, 0, -20, 19.5, Number.NaN]) {
        const result: MonitorFlappingResult = detectMonitorFlapping({
          rows: rows,
          now: NOW,
          rowLimit: rowLimit,
        });

        expect({ rowLimit, transitionCount: result.transitionCount }).toEqual({
          rowLimit,
          transitionCount: 19,
        });
        expect({
          rowLimit,
          mayHaveMoreTransitions: result.mayHaveMoreTransitions,
        }).toEqual({ rowLimit, mayHaveMoreTransitions: false });
      }
    });

    test("a cut read is flapping only on the changes it shows: 20 rows of one status are not", () => {
      // 20 rows of one status inside the window, none of them a change.
      const rows: Array<Row> = flappingRows({ count: 20, everyMinutes: 1 }).map(
        (row: Row): Row => {
          return { ...row, monitorStatusId: operationalId };
        },
      );

      const result: MonitorFlappingResult = detectMonitorFlapping({
        rows: rows,
        now: NOW,
        rowLimit: ROW_LIMIT,
      });

      expect(result.transitionCount).toBe(0);
      expect(result.isFlapping).toBe(false);
      // What came before the rows read is still unknown.
      expect(result.mayHaveMoreTransitions).toBe(true);
    });
  });
});
