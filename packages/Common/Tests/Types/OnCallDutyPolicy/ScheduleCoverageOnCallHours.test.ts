import User from "../../../Models/DatabaseModels/User";
import CalendarEvent from "../../../Types/Calendar/CalendarEvent";
import OneUptimeDate from "../../../Types/Date";
import EventInterval from "../../../Types/Events/EventInterval";
import { HolidayDates } from "../../../Types/OnCallDutyPolicy/HolidayCalendar";
import { LayerProps } from "../../../Types/OnCallDutyPolicy/Layer";
import RestrictionTimes from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import ScheduleOnCallHours, {
  ON_CALL_HOURS_LOOKAHEAD_DAYS,
  OnCallHoursWindow,
} from "../../../Types/OnCallDutyPolicy/ScheduleOnCallHours";
import ScheduleResolution from "../../../Types/OnCallDutyPolicy/ScheduleResolution";
import ScheduleShiftUtil, {
  CoverageGap,
  OnCallShift,
  ScheduleCoverageState,
  ScheduleCoverageStatus,
} from "../../../Types/OnCallDutyPolicy/ScheduleShiftUtil";
import WorkingHours from "../../../Types/OnCallDutyPolicy/WorkingHours";
import {
  noRestriction,
  rotation,
  tzInstant,
  user,
} from "./CalendarFeedTestFixtures";
import { describe, expect, test } from "@jest/globals";
import moment from "moment-timezone";

/*
 * THE COVERAGE OF A SCHEDULE THAT COVERS ONLY ITS LAYERS' ACTIVE HOURS
 * (#12654), through the pipeline the Final schedule, the Layers page and
 * Setup health run:
 *
 *   ScheduleResolution.resolve -> ScheduleShiftUtil.groupEventsIntoShifts
 *     -> getCoverageState, with ScheduleOnCallHours' windows
 *
 * The reporter's schedule: Monday to Friday, 08:00 to 16:00 in Copenhagen.
 * Around the clock it was "23% covered", with every evening and weekend a
 * gap and "No one is currently on call" all night. Read against its on-call
 * hours it is fully covered, and calm at night - while a real gap inside the
 * hours (a week of a person who left the rotation, a layer emptied) is a gap
 * exactly as before.
 */

const COPENHAGEN: string = "Europe/Copenhagen";

const ALICE: User = user("alice");
const BOB: User = user("bob");

const CHRISTMAS_DAY: HolidayDates = {
  startsOn: "2026-12-25",
  endsOn: "2026-12-25",
};

// The three months the Final schedule reads ahead.
const WINDOW_DAYS: number = 90;

function officeHours(
  from: string = "08:00",
  to: string = "16:00",
): RestrictionTimes {
  return WorkingHours.fromSimpleHours({
    days: [0, 1, 2, 3, 4],
    from: from,
    to: to,
    timezone: COPENHAGEN,
  });
}

function officeLayer(data?: {
  users?: Array<User> | undefined;
  holidays?: Array<HolidayDates> | undefined;
  from?: string | undefined;
  to?: string | undefined;
  id?: string | undefined;
}): LayerProps {
  const layer: LayerProps = {
    users: data?.users || [ALICE, BOB],
    // A Monday: turns are a week each, handed over on Monday at 08:00.
    startDateTimeOfLayer: tzInstant("2026-11-02 08:00", COPENHAGEN),
    handOffTime: tzInstant("2026-11-09 08:00", COPENHAGEN),
    rotation: rotation(EventInterval.Week, 1),
    restrictionTimes: officeHours(data?.from, data?.to),
    timezone: COPENHAGEN,
    layerId: data?.id || "office",
  };

  if (data?.holidays) {
    layer.holidays = data.holidays;
  }

  return layer;
}

function coverage(data: {
  layers: Array<LayerProps>;
  now: string;
  coversOnlyActiveHours: boolean;
  windowDays?: number | undefined;
}): ScheduleCoverageState {
  const now: Date = tzInstant(data.now, COPENHAGEN);
  const windowEnd: Date = OneUptimeDate.addRemoveDays(
    now,
    data.windowDays || WINDOW_DAYS,
  );

  const events: Array<CalendarEvent> = ScheduleResolution.resolve({
    layers: data.layers,
    calendarStartDate: now,
    calendarEndDate: windowEnd,
    overrides: [],
  }).events;

  const shifts: Array<OnCallShift> =
    ScheduleShiftUtil.groupEventsIntoShifts(events);

  // Read as far as the window, or as far as paging looks ahead.
  const onCallHours: Array<OnCallHoursWindow> | null =
    ScheduleOnCallHours.getWindowsOfSchedule({
      coversOnlyActiveHours: data.coversOnlyActiveHours,
      layers: data.layers,
      from: now,
      until: OneUptimeDate.addRemoveDays(
        now,
        Math.max(data.windowDays || WINDOW_DAYS, ON_CALL_HOURS_LOOKAHEAD_DAYS),
      ),
    });

  const assignedUserCount: number = new Set(
    data.layers.flatMap((layer: LayerProps): Array<string> => {
      return layer.users.map((each: User): string => {
        return each.id!.toString();
      });
    }),
  ).size;

  return ScheduleShiftUtil.getCoverageState({
    layerCount: data.layers.length,
    assignedUserCount: assignedUserCount,
    shifts: shifts,
    now: now,
    windowEnd: windowEnd,
    onCallHours: onCallHours,
  });
}

function onClock(date: Date | null | undefined): string | null {
  return date
    ? moment.tz(date, COPENHAGEN).format("ddd YYYY-MM-DD HH:mm")
    : null;
}

function describeGaps(gaps: Array<CoverageGap>): Array<string> {
  return gaps.map((gap: CoverageGap): string => {
    return `${onClock(gap.start)} - ${onClock(gap.end)}`;
  });
}

describe("an office-hours schedule read around the clock, as before", () => {
  test("is a quarter covered, with every evening and weekend a gap, and nobody on call at night", () => {
    const state: ScheduleCoverageState = coverage({
      layers: [officeLayer()],
      now: "2026-12-07 20:00",
      coversOnlyActiveHours: false,
    });

    expect(state.status).toBe(ScheduleCoverageStatus.UncoveredNow);
    expect(state.isReadAgainstOnCallHours).toBe(false);
    expect(state.onCallHoursBeginAt).toBeNull();
    // About 40 hours of a 168-hour week.
    expect(state.coverageRatio).toBeGreaterThan(0.2);
    expect(state.coverageRatio).toBeLessThan(0.27);
    expect(state.gaps.length).toBeGreaterThan(50);
  });
});

describe("an office-hours schedule that covers only its layers' active hours", () => {
  test("at night is in its off hours, not a gap, until 08:00 the next morning", () => {
    const state: ScheduleCoverageState = coverage({
      layers: [officeLayer()],
      now: "2026-12-07 20:00",
      coversOnlyActiveHours: true,
    });

    expect(state.status).toBe(ScheduleCoverageStatus.OffHours);
    expect(state.isReadAgainstOnCallHours).toBe(true);
    expect(onClock(state.onCallHoursBeginAt)).toBe("Tue 2026-12-08 08:00");
    expect(state.current).toBeNull();
    expect(onClock(state.next?.start)).toBe("Tue 2026-12-08 08:00");
    // Weekly turns from Monday 2 November: the week of 7 December is Bob's.
    expect(state.next?.userId).toBe("bob");
  });

  test("is fully covered, with no gaps at all over three months", () => {
    const state: ScheduleCoverageState = coverage({
      layers: [officeLayer()],
      now: "2026-12-07 20:00",
      coversOnlyActiveHours: true,
    });

    expect(state.gaps).toEqual([]);
    expect(state.uncoveredSeconds).toBe(0);
    expect(state.coverageRatio).toBe(1);
  });

  test("in its hours is covered as before", () => {
    const state: ScheduleCoverageState = coverage({
      layers: [officeLayer()],
      now: "2026-12-08 10:00",
      coversOnlyActiveHours: true,
    });

    expect(state.status).toBe(ScheduleCoverageStatus.Covered);
    expect(state.onCallHoursBeginAt).toBeNull();
    expect(state.current?.userId).toBe("bob");
  });

  test("over a weekend is off hours until Monday, and on Christmas Day until the Monday after", () => {
    expect(
      onClock(
        coverage({
          layers: [officeLayer()],
          now: "2026-12-12 11:00",
          coversOnlyActiveHours: true,
        }).onCallHoursBeginAt,
      ),
    ).toBe("Mon 2026-12-14 08:00");

    const christmas: ScheduleCoverageState = coverage({
      layers: [officeLayer({ holidays: [CHRISTMAS_DAY] })],
      now: "2026-12-25 10:00",
      coversOnlyActiveHours: true,
    });

    expect(christmas.status).toBe(ScheduleCoverageStatus.OffHours);
    expect(onClock(christmas.onCallHoursBeginAt)).toBe("Mon 2026-12-28 08:00");
    expect(christmas.gaps).toEqual([]);
  });

  test("a layer emptied by mistake is still a schedule nobody is in", () => {
    const state: ScheduleCoverageState = coverage({
      layers: [officeLayer({ users: [] })],
      now: "2026-12-07 20:00",
      coversOnlyActiveHours: true,
    });

    expect(state.status).toBe(ScheduleCoverageStatus.NoUsers);
    expect(state.coverageRatio).toBe(0);
  });

  test("a real gap inside the hours is a gap, with its exact hours, and lowers the ratio", () => {
    /*
     * The morning layer is on call 08:00 to 12:00 and the afternoon layer
     * 13:00 to 16:00, while a third layer, with nobody in it, makes the
     * hours 08:00 to 16:00: 12:00 to 13:00 is a gap every weekday.
     */
    const morning: LayerProps = officeLayer({ to: "12:00", id: "morning" });
    const afternoon: LayerProps = officeLayer({
      from: "13:00",
      to: "16:00",
      id: "afternoon",
    });
    const wholeDayNobodyIn: LayerProps = officeLayer({
      users: [],
      id: "whole-day",
    });

    const state: ScheduleCoverageState = coverage({
      layers: [morning, afternoon, wholeDayNobodyIn],
      now: "2026-12-07 20:00",
      coversOnlyActiveHours: true,
      windowDays: 7,
    });

    expect(state.status).toBe(ScheduleCoverageStatus.OffHours);
    expect(describeGaps(state.gaps)).toEqual([
      "Tue 2026-12-08 12:00 - Tue 2026-12-08 13:00",
      "Wed 2026-12-09 12:00 - Wed 2026-12-09 13:00",
      "Thu 2026-12-10 12:00 - Thu 2026-12-10 13:00",
      "Fri 2026-12-11 12:00 - Fri 2026-12-11 13:00",
      "Mon 2026-12-14 12:00 - Mon 2026-12-14 13:00",
    ]);
    expect(state.uncoveredSeconds).toBe(5 * 60 * 60);
    // Five hours of the 40 meant to be covered.
    expect(state.coverageRatio).toBeCloseTo(35 / 40, 5);
  });

  test("nobody on call inside the hours is uncovered now, not off hours", () => {
    const morning: LayerProps = officeLayer({ to: "12:00", id: "morning" });
    const wholeDayNobodyIn: LayerProps = officeLayer({
      users: [],
      id: "whole-day",
    });

    const state: ScheduleCoverageState = coverage({
      layers: [morning, wholeDayNobodyIn],
      now: "2026-12-08 12:30",
      coversOnlyActiveHours: true,
      windowDays: 7,
    });

    expect(state.status).toBe(ScheduleCoverageStatus.UncoveredNow);
    expect(state.onCallHoursBeginAt).toBeNull();
    expect(describeGaps(state.gaps)[0]).toBe(
      "Tue 2026-12-08 12:30 - Tue 2026-12-08 16:00",
    );
  });

  test("no second of a hand-over at 08:00 is a gap", () => {
    // Monday 14 December: the week's turn starts as the hours do.
    const state: ScheduleCoverageState = coverage({
      layers: [officeLayer()],
      now: "2026-12-11 20:00",
      coversOnlyActiveHours: true,
      windowDays: 7,
    });

    expect(state.gaps).toEqual([]);
    expect(state.coverageRatio).toBe(1);
  });

  test("on-call hours that never come within the weeks paging looks ahead leave a gap, not off hours", () => {
    const state: ScheduleCoverageState = coverage({
      layers: [
        officeLayer({
          holidays: [{ startsOn: "2026-12-01", endsOn: "2027-03-31" }],
        }),
      ],
      now: "2026-12-07 20:00",
      coversOnlyActiveHours: true,
      windowDays: 7,
    });

    expect(state.status).toBe(ScheduleCoverageStatus.UncoveredNow);
    expect(state.onCallHoursBeginAt).toBeNull();
    // Nobody is meant to be on call in the week: nothing is uncovered in it.
    expect(state.gaps).toEqual([]);
    expect(state.coverageRatio).toBe(0);
  });

  test("hours that begin past a short window still say when", () => {
    // Setup health reads a week ahead; the hours begin in ten days.
    const startsLater: LayerProps = {
      ...officeLayer(),
      startDateTimeOfLayer: tzInstant("2026-12-17 08:00", COPENHAGEN),
      handOffTime: tzInstant("2026-12-24 08:00", COPENHAGEN),
    };

    const state: ScheduleCoverageState = coverage({
      layers: [startsLater],
      now: "2026-12-07 20:00",
      coversOnlyActiveHours: true,
      windowDays: 7,
    });

    expect(state.status).toBe(ScheduleCoverageStatus.OffHours);
    expect(onClock(state.onCallHoursBeginAt)).toBe("Thu 2026-12-17 08:00");
    expect(state.gaps).toEqual([]);
    expect(state.coverageRatio).toBe(1);
  });

  test("around-the-clock coverage of a schedule with a 24/7 layer is unchanged by the setting", () => {
    const aroundTheClock: LayerProps = {
      ...officeLayer({ id: "always" }),
      restrictionTimes: noRestriction(),
    };

    const off: ScheduleCoverageState = coverage({
      layers: [officeLayer(), aroundTheClock],
      now: "2026-12-07 20:00",
      coversOnlyActiveHours: false,
      windowDays: 14,
    });
    const on: ScheduleCoverageState = coverage({
      layers: [officeLayer(), aroundTheClock],
      now: "2026-12-07 20:00",
      coversOnlyActiveHours: true,
      windowDays: 14,
    });

    expect(on.status).toBe(off.status);
    expect(on.status).toBe(ScheduleCoverageStatus.Covered);
    expect(on.gaps).toEqual(off.gaps);
    expect(on.coverageRatio).toBe(off.coverageRatio);
  });
});
