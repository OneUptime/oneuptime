import { describe, expect, test } from "@jest/globals";
import { ScheduleTimelineResponse } from "../../../Types/OnCallDutyPolicy/ScheduleTimeline";
import { TimeInterval } from "../../../Types/OnCallDutyPolicy/ScheduleTimelineLayout";
import TimelineModel, {
  AttentionFilter,
  DEFAULT_FILTERS,
  TimelineData,
  TimelineSchedule,
  TimelineShift,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ScheduleTimeline/TimelineModel";

/*
 * THE SCHEDULE TIMELINE READS AN OFFICE-HOURS SCHEDULE AGAINST ITS ON-CALL
 * HOURS (#12654).
 *
 * The customer's schedules were on call Monday to Friday, 08:00 to 16:00 in
 * Copenhagen. The timeline drew every evening and weekend as an amber "No
 * one on call" gap, said "No one on call now" every evening, and listed
 * every one of those schedules under "with coverage gaps" - so a real gap,
 * a weekday afternoon nobody was in, read like all the others.
 *
 * A schedule that covers only its layers' active hours carries its on-call
 * hours, and the timeline now reads it against them: only a gap inside them
 * is a gap, and nobody on call outside them is off hours. A schedule that
 * covers around the clock reads exactly as it always did.
 */

// Monday 14 to Monday 21 September 2026.
const WEEK: TimeInterval = {
  start: new Date("2026-09-14T00:00:00.000Z"),
  end: new Date("2026-09-21T00:00:00.000Z"),
};

// Thursday, 22:00 in Copenhagen (UTC+2): the office has gone home.
const THURSDAY_EVENING: Date = new Date("2026-09-17T20:00:00.000Z");

// Thursday, 10:00 in Copenhagen.
const THURSDAY_MORNING: Date = new Date("2026-09-17T08:00:00.000Z");

const WEEKDAYS: Array<string> = [
  "2026-09-14",
  "2026-09-15",
  "2026-09-16",
  "2026-09-17",
  "2026-09-18",
];

// 08:00 to 16:00 in Copenhagen: 06:00 to 14:00 UTC.
function officeHours(day: string): TimeInterval {
  return {
    start: new Date(`${day}T06:00:00.000Z`),
    end: new Date(`${day}T14:00:00.000Z`),
  };
}

function shift(userName: string, interval: TimeInterval): TimelineShift {
  return {
    key: `${userName}:${interval.start.toISOString()}`,
    userId: `u-${userName.toLowerCase()}`,
    userName,
    start: interval.start,
    end: interval.end,
    layerName: "Office",
    override: null,
  };
}

function schedule(
  id: string,
  extra: Partial<TimelineSchedule>,
): TimelineSchedule {
  return {
    id,
    name: id,
    timezone: "Europe/Copenhagen",
    ownerTeamIds: [],
    isCurrentUserOnRoster: false,
    truncated: false,
    shifts: [],
    ...extra,
  };
}

// Somebody on call through every office hour of the week.
const OFFICE_SHIFTS: Array<TimelineShift> = WEEKDAYS.map((day: string) => {
  return shift(day <= "2026-09-16" ? "Alice" : "Bob", officeHours(day));
});

const OFFICE_HOURS: Array<TimeInterval> = WEEKDAYS.map(officeHours);

// The customer's schedule, set to cover only its layers' active hours.
const OFFICE: TimelineSchedule = schedule("office", {
  shifts: OFFICE_SHIFTS,
  onCallHours: OFFICE_HOURS,
});

// The same schedule, left to cover around the clock.
const AROUND_THE_CLOCK: TimelineSchedule = schedule("around-the-clock", {
  shifts: OFFICE_SHIFTS,
});

/*
 * Covering only its active hours - but on Tuesday nobody is in from 12:00
 * to 16:00 in Copenhagen (10:00 to 14:00 UTC): a real gap.
 */
const OFFICE_WITH_A_HOLE: TimelineSchedule = schedule("office-with-a-hole", {
  shifts: OFFICE_SHIFTS.map((item: TimelineShift): TimelineShift => {
    return item.start.toISOString().startsWith("2026-09-15")
      ? { ...item, end: new Date("2026-09-15T10:00:00.000Z") }
      : item;
  }),
  onCallHours: OFFICE_HOURS,
});

function iso(intervals: Array<TimeInterval>): Array<[string, string]> {
  return intervals.map((interval: TimeInterval): [string, string] => {
    return [interval.start.toISOString(), interval.end.toISOString()];
  });
}

describe("the gaps of a schedule that covers only its layers' active hours", () => {
  test("REGRESSION (#12654): evenings and the weekend are not gaps", () => {
    expect(TimelineModel.getGaps(OFFICE, WEEK)).toEqual([]);
  });

  test("the same schedule around the clock: every evening and the weekend, as before", () => {
    const gaps: Array<TimeInterval> = TimelineModel.getGaps(
      AROUND_THE_CLOCK,
      WEEK,
    );

    // Each night between two office days, plus the nights at either end.
    expect(gaps).toHaveLength(6);
    expect(iso(gaps)[0]).toEqual([
      "2026-09-14T00:00:00.000Z",
      "2026-09-14T06:00:00.000Z",
    ]);
    expect(iso(gaps)[5]).toEqual([
      "2026-09-18T14:00:00.000Z",
      "2026-09-21T00:00:00.000Z",
    ]);
  });

  test("a gap inside the hours is still a gap, cut to the hours", () => {
    expect(iso(TimelineModel.getGaps(OFFICE_WITH_A_HOLE, WEEK))).toEqual([
      ["2026-09-15T10:00:00.000Z", "2026-09-15T14:00:00.000Z"],
    ]);
  });

  test("a turn that starts a few seconds after the hours do is no gap", () => {
    const late: TimelineSchedule = schedule("late", {
      shifts: OFFICE_SHIFTS.map((item: TimelineShift): TimelineShift => {
        return { ...item, start: new Date(item.start.getTime() + 1000) };
      }),
      onCallHours: OFFICE_HOURS,
    });

    expect(TimelineModel.getGaps(late, WEEK)).toEqual([]);
  });

  test("a schedule whose on-call hours hold none of the week: nothing in it is a gap", () => {
    expect(
      TimelineModel.getGaps(
        schedule("closed", { shifts: [], onCallHours: [] }),
        WEEK,
      ),
    ).toEqual([]);
  });

  test("a layer emptied by mistake still leaves a gap in its hours", () => {
    expect(
      TimelineModel.getGaps(
        schedule("emptied", { shifts: [], onCallHours: OFFICE_HOURS }),
        WEEK,
      ),
    ).toEqual(OFFICE_HOURS);
  });
});

describe("now, for a schedule that covers only its layers' active hours", () => {
  test("REGRESSION (#12654): on a Thursday evening it is in its off hours - not uncovered", () => {
    expect(TimelineModel.isOffHoursNow(OFFICE, THURSDAY_EVENING)).toBe(true);
    expect(TimelineModel.isUncoveredNow(OFFICE, THURSDAY_EVENING)).toBe(false);
  });

  test("on a Thursday morning somebody is on call: neither", () => {
    expect(TimelineModel.isOffHoursNow(OFFICE, THURSDAY_MORNING)).toBe(false);
    expect(TimelineModel.isUncoveredNow(OFFICE, THURSDAY_MORNING)).toBe(false);
  });

  test("around the clock, the same evening is uncovered, as before", () => {
    expect(
      TimelineModel.isOffHoursNow(AROUND_THE_CLOCK, THURSDAY_EVENING),
    ).toBe(false);
    expect(
      TimelineModel.isUncoveredNow(AROUND_THE_CLOCK, THURSDAY_EVENING),
    ).toBe(true);
  });

  test("inside its hours with nobody on call, it is uncovered", () => {
    const tuesdayAfternoon: Date = new Date("2026-09-15T12:00:00.000Z");

    expect(
      TimelineModel.isOffHoursNow(OFFICE_WITH_A_HOLE, tuesdayAfternoon),
    ).toBe(false);
    expect(
      TimelineModel.isUncoveredNow(OFFICE_WITH_A_HOLE, tuesdayAfternoon),
    ).toBe(true);
  });
});

/*
 * A Friday evening, with the window ending on Sunday: the hours begin again
 * on Monday, past it. The schedule's roster says when (offHoursUntil, as
 * paging reads it), and it is off hours. With no hours ahead in the window
 * and none on the roster, the hours never come as far as anybody can tell:
 * a page would find nobody and have nothing to wait for, so it is no off
 * hours but a schedule nobody is on call in.
 */
describe("off hours that end past the window", () => {
  // Friday 18 September 2026, 20:00 in Copenhagen.
  const FRIDAY_EVENING: Date = new Date("2026-09-18T18:00:00.000Z");

  // Monday 21 September, 08:00 in Copenhagen.
  const MONDAY_MORNING: Date = new Date("2026-09-21T06:00:00.000Z");

  test("the roster's Monday morning makes a Friday evening off hours", () => {
    const office: TimelineSchedule = {
      ...OFFICE,
      offHoursUntil: MONDAY_MORNING,
    };

    expect(TimelineModel.isOffHoursNow(office, FRIDAY_EVENING)).toBe(true);
    expect(TimelineModel.isUncoveredNow(office, FRIDAY_EVENING)).toBe(false);
  });

  test("with no hours ahead in the window and none on the roster, nobody on call is uncovered", () => {
    expect(TimelineModel.isOffHoursNow(OFFICE, FRIDAY_EVENING)).toBe(false);
    expect(TimelineModel.isUncoveredNow(OFFICE, FRIDAY_EVENING)).toBe(true);
  });

  test("a moment on the roster that has passed says nothing", () => {
    const office: TimelineSchedule = {
      ...OFFICE,
      offHoursUntil: new Date("2026-09-18T17:59:00.000Z"),
    };

    expect(TimelineModel.isOffHoursNow(office, FRIDAY_EVENING)).toBe(false);
    expect(TimelineModel.isUncoveredNow(office, FRIDAY_EVENING)).toBe(true);
  });

  test("a schedule around the clock is never off hours, whatever a roster says", () => {
    const aroundTheClock: TimelineSchedule = {
      ...AROUND_THE_CLOCK,
      offHoursUntil: MONDAY_MORNING,
    };

    expect(TimelineModel.isOffHoursNow(aroundTheClock, FRIDAY_EVENING)).toBe(
      false,
    );
    expect(TimelineModel.isUncoveredNow(aroundTheClock, FRIDAY_EVENING)).toBe(
      true,
    );
  });

  test("somebody on call is neither, whatever the roster says", () => {
    const covered: TimelineSchedule = {
      ...OFFICE,
      offHoursUntil: MONDAY_MORNING,
      shifts: [
        ...OFFICE_SHIFTS,
        shift("Carol", {
          start: new Date("2026-09-18T17:00:00.000Z"),
          end: new Date("2026-09-18T19:00:00.000Z"),
        }),
      ],
    };

    expect(TimelineModel.isOffHoursNow(covered, FRIDAY_EVENING)).toBe(false);
    expect(TimelineModel.isUncoveredNow(covered, FRIDAY_EVENING)).toBe(false);
  });
});

describe("the summary and its filters", () => {
  const ALL: Array<TimelineSchedule> = [
    OFFICE,
    AROUND_THE_CLOCK,
    OFFICE_WITH_A_HOLE,
  ];

  test("REGRESSION (#12654): on a Thursday evening, the office-hours schedules are in off hours, not uncovered", () => {
    expect(
      TimelineModel.summarize({
        schedules: ALL,
        window: WEEK,
        now: THURSDAY_EVENING,
      }),
    ).toEqual({
      total: 3,
      coveredNow: 0,
      uncoveredNow: 1,
      offHoursNow: 2,
      withGaps: 2,
    });
  });

  test('"with coverage gaps" lists the schedule with a real gap and the one around the clock - not the office hours', () => {
    expect(
      TimelineModel.filterSchedules({
        schedules: ALL,
        teams: [],
        filters: { ...DEFAULT_FILTERS, attention: AttentionFilter.HasGaps },
        now: THURSDAY_EVENING,
        window: WEEK,
      }).map((item: TimelineSchedule): string => {
        return item.id;
      }),
    ).toEqual(["around-the-clock", "office-with-a-hole"]);
  });

  test('"no one on call now" lists only the schedule around the clock', () => {
    expect(
      TimelineModel.filterSchedules({
        schedules: ALL,
        teams: [],
        filters: {
          ...DEFAULT_FILTERS,
          attention: AttentionFilter.UncoveredNow,
        },
        now: THURSDAY_EVENING,
        window: WEEK,
      }).map((item: TimelineSchedule): string => {
        return item.id;
      }),
    ).toEqual(["around-the-clock"]);
  });
});

describe("fromResponse", () => {
  function response(
    onCallHours: unknown,
    offHoursUntil?: string | undefined,
  ): ScheduleTimelineResponse {
    return {
      from: WEEK.start.toISOString(),
      to: WEEK.end.toISOString(),
      generatedAt: THURSDAY_EVENING.toISOString(),
      truncated: false,
      totalScheduleCount: 1,
      schedulesTruncated: false,
      schedules: [
        {
          scheduleId: "office",
          scheduleName: "Office hours",
          scheduleTimezone: "Europe/Copenhagen",
          ownerTeamIds: [],
          isCurrentUserOnRoster: false,
          truncated: false,
          shifts: [],
          ...(onCallHours === undefined
            ? {}
            : {
                onCallHours: onCallHours as Array<{
                  start: string;
                  end: string;
                }>,
              }),
          ...(offHoursUntil ? { offHoursUntil: offHoursUntil } : {}),
        },
      ],
      teams: [],
    };
  }

  test("a schedule's on-call hours become Dates", () => {
    const data: TimelineData = TimelineModel.fromResponse(
      response([
        { start: "2026-09-14T06:00:00.000Z", end: "2026-09-14T14:00:00.000Z" },
      ]),
    );

    expect(data.schedules[0]?.onCallHours).toEqual([
      {
        start: new Date("2026-09-14T06:00:00.000Z"),
        end: new Date("2026-09-14T14:00:00.000Z"),
      },
    ]);
  });

  test("none sent - around the clock, or a server from before them - reads around the clock", () => {
    const data: TimelineData = TimelineModel.fromResponse(response(undefined));

    expect(data.schedules[0]?.onCallHours).toBeNull();
    expect(data.schedules[0]?.offHoursUntil).toBeNull();
  });

  test("when the off hours end becomes a Date", () => {
    const data: TimelineData = TimelineModel.fromResponse(
      response([], "2026-09-21T06:00:00.000Z"),
    );

    expect(data.schedules[0]?.offHoursUntil).toEqual(
      new Date("2026-09-21T06:00:00.000Z"),
    );
  });
});
