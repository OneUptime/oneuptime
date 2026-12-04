import User from "../../../Models/DatabaseModels/User";
import CalendarEvent from "../../../Types/Calendar/CalendarEvent";
import DayOfWeek from "../../../Types/Day/DayOfWeek";
import EventInterval from "../../../Types/Events/EventInterval";
import { HolidayDates } from "../../../Types/OnCallDutyPolicy/HolidayCalendar";
import LayerUtil, { LayerProps } from "../../../Types/OnCallDutyPolicy/Layer";
import RestrictionTimes, {
  RestrictionType,
} from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import ScheduleOnCallHours, {
  OffHoursAt,
  ON_CALL_HOURS_LOOKAHEAD_DAYS,
  ON_CALL_HOURS_SETTLE_SECONDS,
  OnCallHoursWindow,
} from "../../../Types/OnCallDutyPolicy/ScheduleOnCallHours";
import ScheduleResolution from "../../../Types/OnCallDutyPolicy/ScheduleResolution";
import WorkingHours from "../../../Types/OnCallDutyPolicy/WorkingHours";
import StartAndEndTime from "../../../Types/Time/StartAndEndTime";
import {
  dailyRestriction,
  noRestriction,
  rotation,
  tzInstant,
  user,
} from "./CalendarFeedTestFixtures";
import { describe, expect, test } from "@jest/globals";
import moment from "moment-timezone";

/*
 * A SCHEDULE'S ON-CALL HOURS (#12654).
 *
 * A schedule that covers only its layers' active hours is meant to have
 * somebody on call inside them, and nobody outside them. Its on-call hours
 * are its layers' restriction times, from when each layer starts, off its
 * holidays - joined - whoever is in the layers.
 *
 * They are read without expanding any rotation (LayerUtil.getActiveWindows),
 * so they are checked here against the engine itself: every layer filled with
 * one stand-in person and resolved by ScheduleResolution, the one answer
 * paging, the roster and the previews read, must be on call exactly then -
 * in Copenhagen, New York, London, Kolkata and Los Angeles, across the days
 * the clocks change and over holidays.
 */

const COPENHAGEN: string = "Europe/Copenhagen";
const NEW_YORK: string = "America/New_York";
const LONDON: string = "Europe/London";
const KOLKATA: string = "Asia/Kolkata";
const LOS_ANGELES: string = "America/Los_Angeles";

const ALICE: User = user("alice");
const BOB: User = user("bob");
const STAND_IN: User = user("stand-in");

const CHRISTMAS_DAY: HolidayDates = {
  startsOn: "2026-12-25",
  endsOn: "2026-12-25",
};

// Monday to Friday, `from` to `to` on the zone's clock.
function weekdays(
  timezone: string,
  from: string = "08:00",
  to: string = "16:00",
): RestrictionTimes {
  return WorkingHours.fromSimpleHours({
    days: [0, 1, 2, 3, 4],
    from: from,
    to: to,
    timezone: timezone,
  });
}

// Friday 18:00 to Monday 08:00 on the zone's clock: the weekend, in one window.
function weekendOnly(timezone: string): RestrictionTimes {
  const restrictionTimes: RestrictionTimes = new RestrictionTimes();
  restrictionTimes.restictionType = RestrictionType.Weekly;
  restrictionTimes.weeklyRestrictionTimes = [
    {
      startDay: DayOfWeek.Friday,
      endDay: DayOfWeek.Monday,
      startTime: tzInstant("2026-01-09 18:00", timezone),
      endTime: tzInstant("2026-01-12 08:00", timezone),
    },
  ];
  return restrictionTimes;
}

function layer(data: {
  restrictionTimes: RestrictionTimes;
  timezone: string;
  users?: Array<User> | undefined;
  startsAt?: string | undefined;
  handOffAt?: string | undefined;
  every?: EventInterval | undefined;
  holidays?: Array<HolidayDates> | undefined;
  id?: string | undefined;
}): LayerProps {
  const props: LayerProps = {
    users: data.users || [ALICE, BOB],
    startDateTimeOfLayer: tzInstant(
      data.startsAt || "2026-01-05 08:00",
      data.timezone,
    ),
    handOffTime: tzInstant(data.handOffAt || "2026-01-12 08:00", data.timezone),
    rotation: rotation(data.every || EventInterval.Week, 1),
    restrictionTimes: data.restrictionTimes,
    timezone: data.timezone,
    layerId: data.id || "layer",
  };

  if (data.holidays) {
    props.holidays = data.holidays;
  }

  return props;
}

/*
 * When the engine puts somebody on call over [from, until) with every layer
 * filled by one stand-in person: the schedule's on-call hours by definition.
 */
function engineHours(
  layers: Array<LayerProps>,
  from: Date,
  until: Date,
): Array<OnCallHoursWindow> {
  const events: Array<CalendarEvent> = ScheduleResolution.resolve({
    layers: layers.map((each: LayerProps): LayerProps => {
      return { ...each, users: [STAND_IN] };
    }),
    calendarStartDate: from,
    calendarEndDate: until,
    overrides: [],
  }).events;

  return joinAcrossSeams(
    events.map((event: CalendarEvent): OnCallHoursWindow => {
      return { start: new Date(event.start), end: new Date(event.end) };
    }),
  );
}

/*
 * Windows joined across the one-second boundaries LayerUtil leaves between
 * the turns it hands over (a turn ending at 12:00:00 and the next starting
 * at 12:00:01): the five seconds ScheduleShiftUtil never counts as a gap.
 */
const SEAM_MILLISECONDS: number = 5 * 1000;

function joinAcrossSeams(
  windows: Array<OnCallHoursWindow>,
): Array<OnCallHoursWindow> {
  const joined: Array<OnCallHoursWindow> = [];

  for (const window of ScheduleOnCallHours.join(windows)) {
    const last: OnCallHoursWindow | undefined = joined[joined.length - 1];

    if (
      last &&
      window.start.getTime() - last.end.getTime() <= SEAM_MILLISECONDS
    ) {
      last.end = window.end;
      continue;
    }

    joined.push({ start: window.start, end: window.end });
  }

  return joined;
}

/*
 * The same hours as the engine's: window for window, each starting and
 * ending within a hand-over's seconds of the engine's - which starts the
 * turn handed over at the hours' start a second late (08:00:01).
 */
function expectSameHours(
  hours: Array<OnCallHoursWindow>,
  engine: Array<OnCallHoursWindow>,
): void {
  const withinSeconds: (first: Date, second: Date) => boolean = (
    first: Date,
    second: Date,
  ): boolean => {
    return (
      Math.abs(first.getTime() - second.getTime()) <=
      ON_CALL_HOURS_SETTLE_SECONDS * 1000
    );
  };

  const mismatches: Array<string> = [];

  for (
    let index: number = 0;
    index < Math.max(hours.length, engine.length);
    index++
  ) {
    const mine: OnCallHoursWindow | undefined = hours[index];
    const theirs: OnCallHoursWindow | undefined = engine[index];

    if (
      !mine ||
      !theirs ||
      !withinSeconds(mine.start, theirs.start) ||
      !withinSeconds(mine.end, theirs.end)
    ) {
      mismatches.push(
        `${mine ? iso([mine])[0] : "none"} vs engine ${
          theirs ? iso([theirs])[0] : "none"
        }`,
      );
    }
  }

  expect(mismatches).toEqual([]);
}

// "Mon 2026-12-07 08:00 - 16:00" on the zone's clock.
function describeWindows(
  windows: Array<OnCallHoursWindow>,
  timezone: string,
): Array<string> {
  return windows.map((window: OnCallHoursWindow): string => {
    const start: moment.Moment = moment.tz(window.start, timezone);
    const end: moment.Moment = moment.tz(window.end, timezone);
    const sameDay: boolean =
      start.format("YYYY-MM-DD") === end.format("YYYY-MM-DD");

    return `${start.format("ddd YYYY-MM-DD HH:mm")} - ${end.format(
      sameDay ? "HH:mm" : "ddd YYYY-MM-DD HH:mm",
    )}`;
  });
}

function iso(windows: Array<OnCallHoursWindow>): Array<string> {
  return windows.map((window: OnCallHoursWindow): string => {
    return `${window.start.toISOString()} - ${window.end.toISOString()}`;
  });
}

function offHoursAt(
  layers: Array<LayerProps>,
  at: string,
  timezone: string,
  options?: {
    coversOnlyActiveHours?: boolean | null | undefined;
    lookaheadDays?: number | undefined;
  },
): OffHoursAt {
  const lookaheadDays: number | undefined = options?.lookaheadDays;

  return ScheduleOnCallHours.getOffHoursAt({
    coversOnlyActiveHours:
      options && "coversOnlyActiveHours" in options
        ? options.coversOnlyActiveHours
        : true,
    layers: layers,
    at: tzInstant(at, timezone),
    lookaheadDays: lookaheadDays,
  });
}

function onClock(date: Date | null, timezone: string): string | null {
  return date ? moment.tz(date, timezone).format("ddd YYYY-MM-DD HH:mm") : null;
}

describe("ScheduleOnCallHours - the hours of an office-hours schedule", () => {
  const office: LayerProps = layer({
    restrictionTimes: weekdays(COPENHAGEN),
    timezone: COPENHAGEN,
  });

  test("are Monday to Friday, 08:00 to 16:00, on the schedule's clock", () => {
    expect(
      describeWindows(
        ScheduleOnCallHours.getWindows({
          layers: [office],
          from: tzInstant("2026-12-05 00:00", COPENHAGEN),
          until: tzInstant("2026-12-14 00:00", COPENHAGEN),
        }),
        COPENHAGEN,
      ),
    ).toEqual([
      "Mon 2026-12-07 08:00 - 16:00",
      "Tue 2026-12-08 08:00 - 16:00",
      "Wed 2026-12-09 08:00 - 16:00",
      "Thu 2026-12-10 08:00 - 16:00",
      "Fri 2026-12-11 08:00 - 16:00",
    ]);
  });

  test("leave out a holiday of the layer", () => {
    expect(
      describeWindows(
        ScheduleOnCallHours.getWindows({
          layers: [
            layer({
              restrictionTimes: weekdays(COPENHAGEN),
              timezone: COPENHAGEN,
              holidays: [CHRISTMAS_DAY],
            }),
          ],
          from: tzInstant("2026-12-21 00:00", COPENHAGEN),
          until: tzInstant("2026-12-29 00:00", COPENHAGEN),
        }),
        COPENHAGEN,
      ),
    ).toEqual([
      "Mon 2026-12-21 08:00 - 16:00",
      "Tue 2026-12-22 08:00 - 16:00",
      "Wed 2026-12-23 08:00 - 16:00",
      "Thu 2026-12-24 08:00 - 16:00",
      "Mon 2026-12-28 08:00 - 16:00",
    ]);
  });

  test("hold eight hours a weekday: 40 hours a week", () => {
    const windows: Array<OnCallHoursWindow> = ScheduleOnCallHours.getWindows({
      layers: [office],
      from: tzInstant("2026-12-07 00:00", COPENHAGEN),
      until: tzInstant("2026-12-14 00:00", COPENHAGEN),
    });

    expect(
      ScheduleOnCallHours.getSecondsWithin(
        windows,
        tzInstant("2026-12-07 00:00", COPENHAGEN),
        tzInstant("2026-12-14 00:00", COPENHAGEN),
      ),
    ).toBe(40 * 60 * 60);
  });

  test("are the same whoever is in the layer, and with nobody in it", () => {
    const from: Date = tzInstant("2026-12-05 00:00", COPENHAGEN);
    const until: Date = tzInstant("2026-12-14 00:00", COPENHAGEN);
    const withAlice: Array<OnCallHoursWindow> = ScheduleOnCallHours.getWindows({
      layers: [{ ...office, users: [ALICE] }],
      from,
      until,
    });
    const withNobody: Array<OnCallHoursWindow> = ScheduleOnCallHours.getWindows(
      {
        layers: [{ ...office, users: [] }],
        from,
        until,
      },
    );

    expect(iso(withNobody)).toEqual(iso(withAlice));
    expect(withNobody).toHaveLength(5);
  });

  test("are not there for a schedule that covers around the clock", () => {
    expect(
      ScheduleOnCallHours.getWindowsOfSchedule({
        coversOnlyActiveHours: false,
        layers: [office],
        from: tzInstant("2026-12-05 00:00", COPENHAGEN),
        until: tzInstant("2026-12-14 00:00", COPENHAGEN),
      }),
    ).toBeNull();

    expect(
      ScheduleOnCallHours.getWindowsOfSchedule({
        coversOnlyActiveHours: undefined,
        layers: [office],
        from: tzInstant("2026-12-05 00:00", COPENHAGEN),
        until: tzInstant("2026-12-14 00:00", COPENHAGEN),
      }),
    ).toBeNull();

    expect(
      ScheduleOnCallHours.getWindowsOfSchedule({
        coversOnlyActiveHours: true,
        layers: [office],
        from: tzInstant("2026-12-05 00:00", COPENHAGEN),
        until: tzInstant("2026-12-14 00:00", COPENHAGEN),
      }),
    ).toHaveLength(5);
  });

  test("of two layers, one after the other, join into one stretch a day", () => {
    const evening: LayerProps = layer({
      restrictionTimes: weekdays(COPENHAGEN, "16:00", "22:00"),
      timezone: COPENHAGEN,
      id: "evening",
    });

    expect(
      describeWindows(
        ScheduleOnCallHours.getWindows({
          layers: [office, evening],
          from: tzInstant("2026-12-07 00:00", COPENHAGEN),
          until: tzInstant("2026-12-09 00:00", COPENHAGEN),
        }),
        COPENHAGEN,
      ),
    ).toEqual(["Mon 2026-12-07 08:00 - 22:00", "Tue 2026-12-08 08:00 - 22:00"]);
  });

  test("begin when a layer starts, not before", () => {
    const startsWednesday: LayerProps = layer({
      restrictionTimes: weekdays(COPENHAGEN),
      timezone: COPENHAGEN,
      startsAt: "2026-12-09 12:00",
      handOffAt: "2026-12-16 08:00",
    });

    expect(
      describeWindows(
        ScheduleOnCallHours.getWindows({
          layers: [startsWednesday],
          from: tzInstant("2026-12-07 00:00", COPENHAGEN),
          until: tzInstant("2026-12-12 00:00", COPENHAGEN),
        }),
        COPENHAGEN,
      ),
    ).toEqual([
      "Wed 2026-12-09 12:00 - 16:00",
      "Thu 2026-12-10 08:00 - 16:00",
      "Fri 2026-12-11 08:00 - 16:00",
    ]);
  });

  test("are nothing for no layers, and for a window that is no window", () => {
    const from: Date = tzInstant("2026-12-07 00:00", COPENHAGEN);

    expect(
      ScheduleOnCallHours.getWindows({ layers: [], from, until: from }),
    ).toEqual([]);
    expect(
      ScheduleOnCallHours.getWindows({ layers: [office], from, until: from }),
    ).toEqual([]);
    expect(
      ScheduleOnCallHours.getWindows({
        layers: [office],
        from,
        until: tzInstant("2026-12-06 00:00", COPENHAGEN),
      }),
    ).toEqual([]);
  });
});

describe("ScheduleOnCallHours - off hours, for a page that found nobody", () => {
  const office: LayerProps = layer({
    restrictionTimes: weekdays(COPENHAGEN),
    timezone: COPENHAGEN,
  });

  const officeOffOnChristmas: LayerProps = layer({
    restrictionTimes: weekdays(COPENHAGEN),
    timezone: COPENHAGEN,
    holidays: [CHRISTMAS_DAY],
  });

  test("an evening is off hours, and the hours begin at 08:00 the next morning", () => {
    const answer: OffHoursAt = offHoursAt(
      [office],
      "2026-12-08 17:30",
      COPENHAGEN,
    );

    expect(answer.isOffHours).toBe(true);
    expect(onClock(answer.onCallHoursBeginAt, COPENHAGEN)).toBe(
      "Wed 2026-12-09 08:00",
    );
  });

  test("a weekend is off hours until Monday 08:00", () => {
    const answer: OffHoursAt = offHoursAt(
      [office],
      "2026-12-12 03:00",
      COPENHAGEN,
    );

    expect(answer.isOffHours).toBe(true);
    expect(onClock(answer.onCallHoursBeginAt, COPENHAGEN)).toBe(
      "Mon 2026-12-14 08:00",
    );
  });

  test("16:00 is off hours already, and 08:00 is not", () => {
    expect(offHoursAt([office], "2026-12-11 16:00", COPENHAGEN)).toEqual({
      isOffHours: true,
      onCallHoursBeginAt: tzInstant("2026-12-14 08:00", COPENHAGEN),
    });
    expect(
      ScheduleOnCallHours.getOffHoursAt({
        coversOnlyActiveHours: true,
        layers: [office],
        at: new Date(
          tzInstant("2026-12-14 08:00", COPENHAGEN).getTime() +
            ON_CALL_HOURS_SETTLE_SECONDS * 1000,
        ),
      }),
    ).toEqual({
      isOffHours: false,
      onCallHoursBeginAt: null,
    });
    expect(offHoursAt([office], "2026-12-14 15:59", COPENHAGEN)).toEqual({
      isOffHours: false,
      onCallHoursBeginAt: null,
    });
    expect(offHoursAt([office], "2026-12-14 07:59", COPENHAGEN)).toEqual({
      isOffHours: true,
      onCallHoursBeginAt: tzInstant("2026-12-14 08:00", COPENHAGEN),
    });
  });

  test("a page in the very first seconds of the hours waits for them to settle", () => {
    /*
     * Monday 14 December is a hand-off day: the engine has the week's
     * person on call from 08:00:01. A page at 08:00:00 finding nobody waits
     * a few seconds, rather than ending as a gap.
     */
    expect(offHoursAt([office], "2026-12-14 08:00", COPENHAGEN)).toEqual({
      isOffHours: true,
      onCallHoursBeginAt: new Date(
        tzInstant("2026-12-14 08:00", COPENHAGEN).getTime() +
          ON_CALL_HOURS_SETTLE_SECONDS * 1000,
      ),
    });

    const engine: Array<OnCallHoursWindow> = engineHours(
      [office],
      tzInstant("2026-12-14 07:00", COPENHAGEN),
      tzInstant("2026-12-14 09:00", COPENHAGEN),
    );

    // Somebody is on call within the seconds the page waits.
    expect(
      ScheduleOnCallHours.isWithin(
        engine,
        new Date(
          tzInstant("2026-12-14 08:00", COPENHAGEN).getTime() +
            ON_CALL_HOURS_SETTLE_SECONDS * 1000,
        ),
      ),
    ).toBe(true);
  });

  test("Christmas Eve after work waits for Monday 28 December, past Christmas Day", () => {
    expect(
      onClock(
        offHoursAt([officeOffOnChristmas], "2026-12-24 17:00", COPENHAGEN)
          .onCallHoursBeginAt,
        COPENHAGEN,
      ),
    ).toBe("Mon 2026-12-28 08:00");

    // Without the holiday, the hours begin on Christmas morning.
    expect(
      onClock(
        offHoursAt([office], "2026-12-24 17:00", COPENHAGEN).onCallHoursBeginAt,
        COPENHAGEN,
      ),
    ).toBe("Fri 2026-12-25 08:00");
  });

  test("the middle of Christmas Day is off hours for a layer off on it", () => {
    expect(
      offHoursAt([officeOffOnChristmas], "2026-12-25 10:00", COPENHAGEN),
    ).toEqual({
      isOffHours: true,
      onCallHoursBeginAt: tzInstant("2026-12-28 08:00", COPENHAGEN),
    });
  });

  test("the weekend the clocks go back waits for Monday 08:00 on the new clock", () => {
    // Copenhagen goes from UTC+2 to UTC+1 at 03:00 on Sunday 25 October 2026.
    const answer: OffHoursAt = offHoursAt(
      [office],
      "2026-10-24 12:00",
      COPENHAGEN,
    );

    expect(answer.onCallHoursBeginAt?.toISOString()).toBe(
      "2026-10-26T07:00:00.000Z",
    );
  });

  test("the weekend the clocks go forward waits for Monday 08:00 on the new clock", () => {
    // Copenhagen goes from UTC+1 to UTC+2 at 02:00 on Sunday 29 March 2026.
    const answer: OffHoursAt = offHoursAt(
      [office],
      "2026-03-28 12:00",
      COPENHAGEN,
    );

    expect(answer.onCallHoursBeginAt?.toISOString()).toBe(
      "2026-03-30T06:00:00.000Z",
    );
  });

  test("is never off hours for a schedule that covers around the clock", () => {
    for (const covers of [false, null, undefined]) {
      expect(
        offHoursAt([office], "2026-12-12 03:00", COPENHAGEN, {
          coversOnlyActiveHours: covers,
        }),
      ).toEqual({ isOffHours: false, onCallHoursBeginAt: null });
    }
  });

  test("is never off hours for a schedule with no layers: nobody could be on call", () => {
    expect(offHoursAt([], "2026-12-12 03:00", COPENHAGEN)).toEqual({
      isOffHours: false,
      onCallHoursBeginAt: null,
    });
  });

  test("is never off hours inside an around-the-clock layer", () => {
    const aroundTheClock: LayerProps = layer({
      restrictionTimes: noRestriction(),
      timezone: COPENHAGEN,
    });

    expect(
      offHoursAt([office, aroundTheClock], "2026-12-12 03:00", COPENHAGEN),
    ).toEqual({ isOffHours: false, onCallHoursBeginAt: null });
  });

  test("before its only layer starts is off hours until it starts", () => {
    const startsNextWeek: LayerProps = layer({
      restrictionTimes: noRestriction(),
      timezone: COPENHAGEN,
      startsAt: "2026-12-14 09:00",
      handOffAt: "2026-12-21 09:00",
    });

    expect(
      offHoursAt([startsNextWeek], "2026-12-08 10:00", COPENHAGEN),
    ).toEqual({
      isOffHours: true,
      onCallHoursBeginAt: tzInstant("2026-12-14 09:00", COPENHAGEN),
    });
  });

  test("with no on-call hours in the weeks ahead, it is a gap and not off hours", () => {
    const offAllWinter: LayerProps = layer({
      restrictionTimes: weekdays(COPENHAGEN),
      timezone: COPENHAGEN,
      holidays: [{ startsOn: "2026-12-01", endsOn: "2027-03-31" }],
    });

    expect(offHoursAt([offAllWinter], "2026-12-08 10:00", COPENHAGEN)).toEqual({
      isOffHours: false,
      onCallHoursBeginAt: null,
    });

    // Looking far enough ahead, the hours begin on the first weekday of April.
    expect(
      onClock(
        offHoursAt([offAllWinter], "2026-12-08 10:00", COPENHAGEN, {
          lookaheadDays: 150,
        }).onCallHoursBeginAt,
        COPENHAGEN,
      ),
    ).toBe("Thu 2027-04-01 08:00");
  });

  test("looks ahead long enough for a shutdown over Christmas and New Year", () => {
    const closedOverTheHolidays: LayerProps = layer({
      restrictionTimes: weekdays(COPENHAGEN),
      timezone: COPENHAGEN,
      holidays: [{ startsOn: "2026-12-19", endsOn: "2027-01-10" }],
    });

    expect(ON_CALL_HOURS_LOOKAHEAD_DAYS).toBeGreaterThanOrEqual(31);
    expect(
      onClock(
        offHoursAt([closedOverTheHolidays], "2026-12-18 16:30", COPENHAGEN)
          .onCallHoursBeginAt,
        COPENHAGEN,
      ),
    ).toBe("Mon 2027-01-11 08:00");
  });

  test("an overnight layer covers past midnight, so 02:00 is inside its hours", () => {
    const nights: LayerProps = layer({
      restrictionTimes: dailyRestriction("22:00", "06:00", NEW_YORK),
      timezone: NEW_YORK,
    });

    expect(offHoursAt([nights], "2026-12-09 02:00", NEW_YORK).isOffHours).toBe(
      false,
    );
    expect(
      onClock(
        offHoursAt([nights], "2026-12-09 06:00", NEW_YORK).onCallHoursBeginAt,
        NEW_YORK,
      ),
    ).toBe("Wed 2026-12-09 22:00");
  });

  test("a weekend-only layer is off on weekdays until Friday 18:00", () => {
    const weekends: LayerProps = layer({
      restrictionTimes: weekendOnly(LONDON),
      timezone: LONDON,
    });

    expect(
      onClock(
        offHoursAt([weekends], "2026-12-08 12:00", LONDON).onCallHoursBeginAt,
        LONDON,
      ),
    ).toBe("Fri 2026-12-11 18:00");
    expect(offHoursAt([weekends], "2026-12-13 12:00", LONDON).isOffHours).toBe(
      false,
    );
  });
});

describe("ScheduleOnCallHours - the same hours the engine puts somebody on call", () => {
  type Case = {
    name: string;
    layers: Array<LayerProps>;
    from: Date;
    until: Date;
  };

  const cases: Array<Case> = [
    {
      name: "office hours in Copenhagen, weekly turns, over the clocks going back and Christmas",
      layers: [
        layer({
          restrictionTimes: weekdays(COPENHAGEN),
          timezone: COPENHAGEN,
          holidays: [CHRISTMAS_DAY],
        }),
      ],
      from: tzInstant("2026-10-15 13:17", COPENHAGEN),
      until: tzInstant("2027-01-08 11:00", COPENHAGEN),
    },
    {
      name: "office hours in Copenhagen over the clocks going forward",
      layers: [
        layer({
          restrictionTimes: weekdays(COPENHAGEN),
          timezone: COPENHAGEN,
          every: EventInterval.Day,
          handOffAt: "2026-01-06 12:00",
        }),
      ],
      from: tzInstant("2026-03-20 00:00", COPENHAGEN),
      until: tzInstant("2026-04-10 00:00", COPENHAGEN),
    },
    {
      name: "nights in New York, 22:00 to 06:00, over both clock changes",
      layers: [
        layer({
          restrictionTimes: dailyRestriction("22:00", "06:00", NEW_YORK),
          timezone: NEW_YORK,
          every: EventInterval.Day,
          handOffAt: "2026-01-06 23:00",
        }),
      ],
      from: tzInstant("2026-02-25 03:00", NEW_YORK),
      until: tzInstant("2026-03-20 00:00", NEW_YORK),
    },
    {
      name: "nights in New York over the clocks going back",
      layers: [
        layer({
          restrictionTimes: dailyRestriction("22:00", "06:00", NEW_YORK),
          timezone: NEW_YORK,
          every: EventInterval.Day,
          handOffAt: "2026-01-06 23:00",
        }),
      ],
      from: tzInstant("2026-10-20 12:00", NEW_YORK),
      until: tzInstant("2026-11-12 00:00", NEW_YORK),
    },
    {
      name: "weekends only in London, Friday 18:00 to Monday 08:00",
      layers: [
        layer({
          restrictionTimes: weekendOnly(LONDON),
          timezone: LONDON,
        }),
      ],
      from: tzInstant("2026-10-01 00:00", LONDON),
      until: tzInstant("2026-11-30 00:00", LONDON),
    },
    {
      name: "around the clock in Kolkata, off on two holidays",
      layers: [
        layer({
          restrictionTimes: noRestriction(),
          timezone: KOLKATA,
          holidays: [
            { startsOn: "2026-10-20", endsOn: "2026-10-21" },
            { startsOn: "2026-11-08", endsOn: "2026-11-08" },
          ],
        }),
      ],
      from: tzInstant("2026-10-01 00:00", KOLKATA),
      until: tzInstant("2026-11-30 00:00", KOLKATA),
    },
    {
      name: "a day layer and an evening layer in Copenhagen, the evening one starting late",
      layers: [
        layer({
          restrictionTimes: weekdays(COPENHAGEN),
          timezone: COPENHAGEN,
          id: "day",
        }),
        layer({
          restrictionTimes: weekdays(COPENHAGEN, "15:00", "21:30"),
          timezone: COPENHAGEN,
          startsAt: "2026-11-18 19:00",
          handOffAt: "2026-11-25 19:00",
          id: "evening",
        }),
      ],
      from: tzInstant("2026-11-09 00:00", COPENHAGEN),
      until: tzInstant("2026-12-10 00:00", COPENHAGEN),
    },
    {
      name: "office hours in Los Angeles, off on Thanksgiving, and a weekend layer in London",
      layers: [
        layer({
          restrictionTimes: weekdays(LOS_ANGELES, "09:00", "17:00"),
          timezone: LOS_ANGELES,
          holidays: [{ startsOn: "2026-11-26", endsOn: "2026-11-27" }],
          id: "la",
        }),
        layer({
          restrictionTimes: weekendOnly(LONDON),
          timezone: LONDON,
          id: "london",
        }),
      ],
      from: tzInstant("2026-10-26 00:00", LOS_ANGELES),
      until: tzInstant("2026-12-07 00:00", LOS_ANGELES),
    },
  ];

  for (const each of cases) {
    test(each.name, () => {
      const hours: Array<OnCallHoursWindow> = ScheduleOnCallHours.getWindows({
        layers: each.layers,
        from: each.from,
        until: each.until,
      });

      expect(hours.length).toBeGreaterThan(0);
      // The hours are whole: no boundaries of their own to join.
      expect(iso(joinAcrossSeams(hours))).toEqual(iso(hours));
      expectSameHours(hours, engineHours(each.layers, each.from, each.until));
    });
  }

  test("every starting minute of a week in Copenhagen gives the engine's answer at that minute", () => {
    const layers: Array<LayerProps> = [
      layer({
        restrictionTimes: weekdays(COPENHAGEN),
        timezone: COPENHAGEN,
        holidays: [CHRISTMAS_DAY],
      }),
    ];
    const weekStart: Date = tzInstant("2026-12-21 00:00", COPENHAGEN);

    // Every 97 minutes through the week of Christmas: odd moments, and all of the clock.
    for (let minutes: number = 0; minutes < 7 * 24 * 60; minutes += 97) {
      const at: Date = moment(weekStart).add(minutes, "minutes").toDate();
      const until: Date = moment(at).add(10, "days").toDate();
      const engine: Array<OnCallHoursWindow> = engineHours(layers, at, until);
      const answer: OffHoursAt = ScheduleOnCallHours.getOffHoursAt({
        coversOnlyActiveHours: true,
        layers: layers,
        at: at,
      });

      const engineOnCallNow: boolean = ScheduleOnCallHours.isWithin(engine, at);

      expect(answer.isOffHours).toBe(!engineOnCallNow);

      if (engineOnCallNow) {
        expect(answer.onCallHoursBeginAt).toBeNull();
        continue;
      }

      // The engine's first person comes on call within a hand-over's seconds of it.
      const engineStart: Date | null = ScheduleOnCallHours.getNextStart(
        engine,
        at,
      );

      expect(engineStart).not.toBeNull();
      expect(
        Math.abs(answer.onCallHoursBeginAt!.getTime() - engineStart!.getTime()),
      ).toBeLessThanOrEqual(ON_CALL_HOURS_SETTLE_SECONDS * 1000);
    }
  });
});

describe("LayerUtil.getActiveWindows", () => {
  test("reads restriction times saved as JSON, as a layer read from the database has them", () => {
    const restrictionTimes: RestrictionTimes = weekdays(COPENHAGEN);

    const fromJSON: Array<StartAndEndTime> = new LayerUtil().getActiveWindows({
      startDateTimeOfLayer: tzInstant("2026-01-05 08:00", COPENHAGEN),
      restrictionTimes: restrictionTimes.toJSON() as any,
      timezone: COPENHAGEN,
      from: tzInstant("2026-12-07 00:00", COPENHAGEN),
      until: tzInstant("2026-12-08 00:00", COPENHAGEN),
    });

    expect(
      fromJSON.map((time: StartAndEndTime): string => {
        return `${time.startTime.toISOString()} - ${time.endTime.toISOString()}`;
      }),
    ).toEqual(["2026-12-07T07:00:00.000Z - 2026-12-07T15:00:00.000Z"]);
  });

  test("leave the restriction times given as they were", () => {
    const restrictionTimes: RestrictionTimes = dailyRestriction(
      "22:00",
      "06:00",
      NEW_YORK,
    );
    const before: string = JSON.stringify(restrictionTimes.toJSON());

    new LayerUtil().getActiveWindows({
      startDateTimeOfLayer: tzInstant("2026-01-05 08:00", NEW_YORK),
      restrictionTimes: restrictionTimes,
      timezone: NEW_YORK,
      from: tzInstant("2026-03-01 00:00", NEW_YORK),
      until: tzInstant("2026-03-20 00:00", NEW_YORK),
    });

    expect(JSON.stringify(restrictionTimes.toJSON())).toBe(before);
  });

  test("are nothing for a layer that starts after the window", () => {
    expect(
      new LayerUtil().getActiveWindows({
        startDateTimeOfLayer: tzInstant("2027-01-05 08:00", COPENHAGEN),
        restrictionTimes: noRestriction(),
        timezone: COPENHAGEN,
        from: tzInstant("2026-12-07 00:00", COPENHAGEN),
        until: tzInstant("2026-12-08 00:00", COPENHAGEN),
      }),
    ).toEqual([]);
  });
});

describe("ScheduleOnCallHours - inside and outside the hours", () => {
  // Minutes from a fixed moment, for windows that read at a glance.
  const base: number = Date.UTC(2026, 11, 7, 0, 0, 0);

  function minutes(from: number, to: number): OnCallHoursWindow {
    return {
      start: new Date(base + from * 60 * 1000),
      end: new Date(base + to * 60 * 1000),
    };
  }

  function asMinutes(windows: Array<OnCallHoursWindow>): Array<string> {
    return windows.map((window: OnCallHoursWindow): string => {
      return `${(window.start.getTime() - base) / 60000}-${
        (window.end.getTime() - base) / 60000
      }`;
    });
  }

  test("join puts windows in order and joins those that meet or overlap", () => {
    const given: Array<OnCallHoursWindow> = [
      minutes(50, 60),
      minutes(0, 10),
      minutes(10, 20),
      minutes(15, 18),
      minutes(30, 30),
      minutes(40, 45),
    ];
    const copy: string = JSON.stringify(given);

    expect(asMinutes(ScheduleOnCallHours.join(given))).toEqual([
      "0-20",
      "40-45",
      "50-60",
    ]);
    // The windows given are not changed.
    expect(JSON.stringify(given)).toBe(copy);
  });

  test("clip keeps the parts of gaps inside the hours", () => {
    expect(
      asMinutes(
        ScheduleOnCallHours.clip(
          [minutes(0, 10), minutes(20, 30), minutes(40, 50)],
          [minutes(5, 25), minutes(45, 46)],
        ),
      ),
    ).toEqual(["5-10", "20-25", "45-46"]);
  });

  test("outside keeps the parts of gaps outside the hours", () => {
    expect(
      asMinutes(
        ScheduleOnCallHours.outside(
          [minutes(0, 10), minutes(20, 30), minutes(40, 50)],
          [minutes(5, 25), minutes(45, 46)],
        ),
      ),
    ).toEqual(["0-5", "25-30", "40-45", "46-50"]);
  });

  test("inside and outside together are the gaps given, for any hours", () => {
    let seed: number = 12654;
    const random: () => number = (): number => {
      seed = (seed * 1103515245 + 12345) % 2147483648;
      return seed / 2147483648;
    };

    for (let round: number = 0; round < 200; round++) {
      const pick: () => Array<OnCallHoursWindow> = () => {
        const windows: Array<OnCallHoursWindow> = [];
        for (let index: number = 0; index < 6; index++) {
          const start: number = Math.floor(random() * 200);
          windows.push(minutes(start, start + 1 + Math.floor(random() * 40)));
        }
        return ScheduleOnCallHours.join(windows);
      };

      const gaps: Array<OnCallHoursWindow> = pick();
      const hours: Array<OnCallHoursWindow> = pick();
      const inside: Array<OnCallHoursWindow> = ScheduleOnCallHours.clip(
        gaps,
        hours,
      );
      const outside: Array<OnCallHoursWindow> = ScheduleOnCallHours.outside(
        gaps,
        hours,
      );

      expect(
        asMinutes(ScheduleOnCallHours.join([...inside, ...outside])),
      ).toEqual(asMinutes(gaps));

      for (const part of inside) {
        expect(ScheduleOnCallHours.isWithin(hours, part.start)).toBe(true);
      }

      for (const part of outside) {
        expect(ScheduleOnCallHours.isWithin(hours, part.start)).toBe(false);
      }
    }
  });

  test("getNextStart is the moment itself inside the hours, the next start outside, and nothing after the last", () => {
    const hours: Array<OnCallHoursWindow> = [minutes(10, 20), minutes(30, 40)];

    expect(
      ScheduleOnCallHours.getNextStart(hours, minutes(15, 16).start)?.getTime(),
    ).toBe(minutes(15, 16).start.getTime());
    expect(
      ScheduleOnCallHours.getNextStart(hours, minutes(20, 21).start)?.getTime(),
    ).toBe(minutes(30, 31).start.getTime());
    expect(
      ScheduleOnCallHours.getNextStart(hours, minutes(40, 41).start),
    ).toBeNull();
  });

  test("getSecondsWithin counts only the hours inside the window", () => {
    expect(
      ScheduleOnCallHours.getSecondsWithin(
        [minutes(0, 10), minutes(20, 30)],
        minutes(5, 6).start,
        minutes(25, 26).start,
      ),
    ).toBe(10 * 60);
  });
});

/*
 * What the schedules list, a policy's levels and the Schedule Timeline read
 * of a schedule's roster (rosterOffHoursUntil): when its off hours end, only
 * while that is ahead - a moment that has passed means the hours began and
 * the roster has not caught up, and must never make a gap look calm.
 */
describe("ScheduleOnCallHours.getRosterOffHoursUntil", () => {
  const NOW: Date = new Date("2026-12-04T18:00:00.000Z");

  test("a moment ahead is when the off hours end", () => {
    expect(
      ScheduleOnCallHours.getRosterOffHoursUntil(
        new Date("2026-12-07T07:00:00.000Z"),
        NOW,
      ),
    ).toEqual(new Date("2026-12-07T07:00:00.000Z"));
  });

  test("as the API sends it, an ISO string", () => {
    expect(
      ScheduleOnCallHours.getRosterOffHoursUntil(
        "2026-12-07T07:00:00.000Z",
        NOW,
      ),
    ).toEqual(new Date("2026-12-07T07:00:00.000Z"));
  });

  test("a moment that has passed, or is now, says nothing", () => {
    for (const until of [
      new Date("2026-12-04T17:59:59.000Z"),
      new Date("2026-12-04T18:00:00.000Z"),
    ]) {
      expect(ScheduleOnCallHours.getRosterOffHoursUntil(until, NOW)).toBeNull();
    }
  });

  test("nothing, or nothing readable, says nothing", () => {
    for (const until of [null, undefined, "", "not a date"]) {
      expect(ScheduleOnCallHours.getRosterOffHoursUntil(until, NOW)).toBeNull();
    }
  });
});

/*
 * The Final Schedule reads three months ahead; paging looks 62 days ahead
 * for the hours to begin again. A schedule's on-call hours are read as far
 * as the later of the two: a gap in the third month is still a gap, and
 * off hours that end past a short window are still off hours.
 */
describe("ScheduleOnCallHours.getReadUntil", () => {
  const NOW: Date = new Date("2026-12-04T18:00:00.000Z");

  test("a window longer than the look-ahead is read to its end", () => {
    const windowEnd: Date = new Date("2027-03-04T18:00:00.000Z");

    expect(ScheduleOnCallHours.getReadUntil(NOW, windowEnd)).toEqual(windowEnd);
  });

  test("a shorter window is read on as far as paging looks ahead", () => {
    expect(
      ScheduleOnCallHours.getReadUntil(
        NOW,
        new Date("2026-12-11T18:00:00.000Z"),
      ).getTime(),
    ).toBe(NOW.getTime() + ON_CALL_HOURS_LOOKAHEAD_DAYS * 24 * 3600 * 1000);
  });

  test("REGRESSION: an office-hours gap in the third month of the Final Schedule's window is counted", () => {
    // Mon-Fri 08:00-16:00 in Copenhagen.
    const office: LayerProps = layer({
      restrictionTimes: weekdays(COPENHAGEN),
      timezone: COPENHAGEN,
    });

    const windowEnd: Date = new Date("2027-03-04T18:00:00.000Z");

    const windows: Array<OnCallHoursWindow> = ScheduleOnCallHours.getWindows({
      layers: [office],
      from: NOW,
      until: ScheduleOnCallHours.getReadUntil(NOW, windowEnd),
    });

    // The last of them is in the window's last days, not 62 days out.
    expect(windows[windows.length - 1]!.end.getTime()).toBeGreaterThan(
      new Date("2027-03-01T00:00:00.000Z").getTime(),
    );
  });
});
