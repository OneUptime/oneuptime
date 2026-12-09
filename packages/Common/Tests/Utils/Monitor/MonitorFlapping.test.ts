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
});
