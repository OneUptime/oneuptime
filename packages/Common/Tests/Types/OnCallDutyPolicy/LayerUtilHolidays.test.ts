import User from "../../../Models/DatabaseModels/User";
import CalendarEvent from "../../../Types/Calendar/CalendarEvent";
import EventInterval from "../../../Types/Events/EventInterval";
import { HolidayDates } from "../../../Types/OnCallDutyPolicy/HolidayCalendar";
import LayerUtil, { LayerProps } from "../../../Types/OnCallDutyPolicy/Layer";
import OnCallCalendarFeedUtil, {
  CoverageEnvelopeResult,
} from "../../../Types/OnCallDutyPolicy/OnCallCalendarFeedUtil";
import RestrictionTimes from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import ScheduleResolution, {
  NextInRotation,
} from "../../../Types/OnCallDutyPolicy/ScheduleResolution";
import { TimeSegment } from "../../../Types/OnCallDutyPolicy/ShiftSeamUtil";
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
 * A LAYER THAT IS OFF ON HOLIDAYS (#12639).
 *
 * A team on call Monday to Friday, 08:00 to 16:00 in Copenhagen, used to
 * need a user override for every person on every holiday to have nobody on
 * call on Christmas Day. With the layer off on the holidays of a calendar
 * that holds 25 December, nobody is - with no override at all - and:
 *
 *   - whoever joins the layer later is off on the holiday too, at once;
 *   - whose turn it is goes on as it would have: a holiday is cut out of the
 *     turn it falls in, as a restriction is, and the rotation is not moved;
 *   - a layer below takes over on the holiday, as it does outside a
 *     layer's restriction times;
 *   - the days are read on the schedule's clock, midnight to midnight, on
 *     the days the clocks change too.
 *
 * Everything goes through ScheduleResolution, the one answer the roster,
 * paging, the timeline, the calendar feeds and the Dashboard's previews read.
 */

const COPENHAGEN: string = "Europe/Copenhagen";
const LOS_ANGELES: string = "America/Los_Angeles";

const ALICE: User = user("alice");
const BOB: User = user("bob");
const CAROL: User = user("carol");
const DAVE: User = user("dave");

const CHRISTMAS_DAY: HolidayDates = {
  startsOn: "2026-12-25",
  endsOn: "2026-12-25",
};

// Monday to Friday, 08:00 to 16:00 on the zone's clock.
function officeHours(timezone: string): RestrictionTimes {
  return WorkingHours.fromSimpleHours({
    days: [0, 1, 2, 3, 4],
    from: "08:00",
    to: "16:00",
    timezone: timezone,
  });
}

function officeLayer(data: {
  users: Array<User>;
  holidays?: Array<HolidayDates> | undefined;
  timezone?: string | undefined;
}): LayerProps {
  const timezone: string = data.timezone || COPENHAGEN;

  const layer: LayerProps = {
    users: data.users,
    // A Monday: turns are a week each, handed over on Monday at 08:00.
    startDateTimeOfLayer: tzInstant("2026-11-02 08:00", timezone),
    handOffTime: tzInstant("2026-11-09 08:00", timezone),
    rotation: rotation(EventInterval.Week, 1),
    restrictionTimes: officeHours(timezone),
    timezone: timezone,
    layerId: "office",
  };

  if (data.holidays) {
    layer.holidays = data.holidays;
  }

  return layer;
}

function aroundTheClockLayer(data: {
  users: Array<User>;
  holidays?: Array<HolidayDates> | undefined;
  timezone: string;
}): LayerProps {
  const layer: LayerProps = {
    users: data.users,
    // Handed over on Wednesdays at 09:00: never at a holiday's midnight.
    startDateTimeOfLayer: tzInstant("2026-01-07 09:00", data.timezone),
    handOffTime: tzInstant("2026-01-14 09:00", data.timezone),
    rotation: rotation(EventInterval.Week, 1),
    restrictionTimes: noRestriction(),
    timezone: data.timezone,
    layerId: "around-the-clock",
  };

  if (data.holidays) {
    layer.holidays = data.holidays;
  }

  return layer;
}

function resolve(data: {
  layers: Array<LayerProps>;
  from: string;
  until: string;
  timezone?: string | undefined;
}): Array<CalendarEvent> {
  const timezone: string = data.timezone || COPENHAGEN;

  return ScheduleResolution.resolve({
    layers: data.layers,
    calendarStartDate: tzInstant(data.from, timezone),
    calendarEndDate: tzInstant(data.until, timezone),
    overrides: [],
  }).events;
}

// "alice Thu 2026-12-24 08:00 - 16:00", on the zone's clock.
function describeShifts(
  events: Array<CalendarEvent>,
  timezone: string = COPENHAGEN,
): Array<string> {
  return events.map((event: CalendarEvent): string => {
    const start: moment.Moment = moment.tz(event.start, timezone);
    const end: moment.Moment = moment.tz(event.end, timezone);

    return `${event.title} ${start.format("ddd YYYY-MM-DD HH:mm")} - ${
      end.isSame(start, "day")
        ? end.format("HH:mm")
        : end.format("ddd YYYY-MM-DD HH:mm")
    }`;
  });
}

// Who is on call at a moment on the zone's clock, or null for nobody.
function onCallAt(
  layers: Array<LayerProps>,
  wallClock: string,
  timezone: string = COPENHAGEN,
): string | null {
  const answer: NextInRotation | null =
    ScheduleResolution.resolveNextInRotation({
      layers: layers,
      at: tzInstant(wallClock, timezone),
    });

  return answer ? answer.onCallUserId : null;
}

function overlapsDay(
  event: CalendarEvent,
  day: string,
  timezone: string,
): boolean {
  const dayStart: number = tzInstant(`${day} 00:00`, timezone).getTime();
  const dayEnd: number = moment
    .tz(`${day} 00:00`, "YYYY-MM-DD HH:mm", timezone)
    .add(1, "day")
    .valueOf();

  return event.start.getTime() < dayEnd && event.end.getTime() > dayStart;
}

describe("Monday to Friday, 08:00 to 16:00 in Copenhagen, off on 25 December", () => {
  test("nobody is on call on Christmas Day, with no override", () => {
    const shifts: Array<CalendarEvent> = resolve({
      layers: [officeLayer({ users: [ALICE, BOB], holidays: [CHRISTMAS_DAY] })],
      from: "2026-12-21 00:00",
      until: "2026-12-28 00:00",
    });

    // The week of 21 December is Bob's turn.
    expect(describeShifts(shifts)).toEqual([
      "bob Mon 2026-12-21 08:00 - 16:00",
      "bob Tue 2026-12-22 08:00 - 16:00",
      "bob Wed 2026-12-23 08:00 - 16:00",
      "bob Thu 2026-12-24 08:00 - 16:00",
    ]);

    for (const shift of shifts) {
      expect(overlapsDay(shift, "2026-12-25", COPENHAGEN)).toBe(false);
    }
  });

  test("and without the calendar, Christmas Day was a working day like any other", () => {
    const shifts: Array<CalendarEvent> = resolve({
      layers: [officeLayer({ users: [ALICE, BOB] })],
      from: "2026-12-21 00:00",
      until: "2026-12-28 00:00",
    });

    expect(describeShifts(shifts)).toContain(
      "bob Fri 2026-12-25 08:00 - 16:00",
    );
  });

  test("who is on call at 10:00 on Christmas Day: nobody; on the 24th and the 28th, as before", () => {
    const layers: Array<LayerProps> = [
      officeLayer({ users: [ALICE, BOB], holidays: [CHRISTMAS_DAY] }),
    ];

    expect(onCallAt(layers, "2026-12-25 10:00")).toBe(null);
    expect(onCallAt(layers, "2026-12-25 08:00")).toBe(null);
    expect(onCallAt(layers, "2026-12-24 10:00")).toBe("bob");
    expect(onCallAt(layers, "2026-12-28 10:00")).toBe("alice");
  });

  test("whoever joins the layer is off on the holiday too, at once", () => {
    const withCarol: Array<LayerProps> = [
      officeLayer({
        users: [ALICE, BOB, CAROL],
        holidays: [CHRISTMAS_DAY],
      }),
    ];

    const shifts: Array<CalendarEvent> = resolve({
      layers: withCarol,
      from: "2026-12-07 00:00",
      until: "2027-01-04 00:00",
    });

    // Carol takes her turns...
    expect(
      shifts.some((shift: CalendarEvent): boolean => {
        return shift.title === "carol";
      }),
    ).toBe(true);

    // ...and nobody, Carol included, is on call on Christmas Day.
    for (const shift of shifts) {
      expect(overlapsDay(shift, "2026-12-25", COPENHAGEN)).toBe(false);
    }

    expect(onCallAt(withCarol, "2026-12-25 10:00")).toBe(null);
  });

  test("whose turn it is goes on as it would have: the holiday moves no turn", () => {
    const window: { from: string; until: string } = {
      from: "2026-11-30 00:00",
      until: "2027-02-01 00:00",
    };

    const withHoliday: Array<CalendarEvent> = resolve({
      layers: [officeLayer({ users: [ALICE, BOB], holidays: [CHRISTMAS_DAY] })],
      ...window,
    });

    const without: Array<CalendarEvent> = resolve({
      layers: [officeLayer({ users: [ALICE, BOB] })],
      ...window,
    });

    // Every shift but Christmas Day's is the same person at the same time.
    expect(describeShifts(withHoliday)).toEqual(
      describeShifts(
        without.filter((shift: CalendarEvent): boolean => {
          return !overlapsDay(shift, "2026-12-25", COPENHAGEN);
        }),
      ),
    );
  });

  test("a turn that falls on holidays alone still passes to the next person", () => {
    /*
     * Daily turns: Friday 25 December is Alice's, and the turn after it -
     * Monday 28 December - is Bob's, with the holiday or without it.
     */
    const daily: LayerProps = {
      ...officeLayer({ users: [ALICE, BOB], holidays: [CHRISTMAS_DAY] }),
      rotation: rotation(EventInterval.Day, 1),
      startDateTimeOfLayer: tzInstant("2026-12-21 08:00", COPENHAGEN),
      handOffTime: tzInstant("2026-12-22 08:00", COPENHAGEN),
    };

    const withoutHoliday: LayerProps = { ...daily };
    delete withoutHoliday.holidays;

    const window: { from: string; until: string } = {
      from: "2026-12-21 00:00",
      until: "2027-01-02 00:00",
    };

    const withHolidayShifts: Array<string> = describeShifts(
      resolve({ layers: [daily], ...window }),
    );
    const withoutShifts: Array<CalendarEvent> = resolve({
      layers: [withoutHoliday],
      ...window,
    });

    expect(describeShifts(withoutShifts)).toContain(
      "alice Fri 2026-12-25 08:00 - 16:00",
    );
    expect(withHolidayShifts).toContain("bob Mon 2026-12-28 08:00 - 16:00");
    expect(withHolidayShifts).toEqual(
      describeShifts(
        withoutShifts.filter((shift: CalendarEvent): boolean => {
          return !overlapsDay(shift, "2026-12-25", COPENHAGEN);
        }),
      ),
    );
  });

  test("a layer below takes over on the holiday", () => {
    const layers: Array<LayerProps> = [
      officeLayer({ users: [ALICE, BOB], holidays: [CHRISTMAS_DAY] }),
      aroundTheClockLayer({ users: [DAVE], timezone: COPENHAGEN }),
    ];

    expect(onCallAt(layers, "2026-12-24 10:00")).toBe("bob");
    expect(onCallAt(layers, "2026-12-25 10:00")).toBe("dave");
    expect(onCallAt(layers, "2026-12-28 10:00")).toBe("alice");

    const shifts: Array<CalendarEvent> = resolve({
      layers: layers,
      from: "2026-12-24 12:00",
      until: "2026-12-26 12:00",
    });

    expect(describeShifts(shifts)).toEqual([
      "bob Thu 2026-12-24 12:00 - 16:00",
      "dave Thu 2026-12-24 16:00 - Sat 2026-12-26 12:00",
    ]);
  });

  test("the next few turns are counted after the holidays", () => {
    const events: Array<CalendarEvent> = new LayerUtil().getEvents(
      {
        ...officeLayer({ users: [ALICE, BOB], holidays: [CHRISTMAS_DAY] }),
        calendarStartDate: tzInstant("2026-12-24 00:00", COPENHAGEN),
        calendarEndDate: tzInstant("2027-01-31 00:00", COPENHAGEN),
      },
      { getNumberOfEvents: 3 },
    );

    // Asked for three, the expansion stops at the first turn that has them.
    expect(describeShifts(events.slice(0, 3))).toEqual([
      "bob Thu 2026-12-24 08:00 - 16:00",
      "alice Mon 2026-12-28 08:00 - 16:00",
      "alice Tue 2026-12-29 08:00 - 16:00",
    ]);

    for (const event of events) {
      expect(overlapsDay(event, "2026-12-25", COPENHAGEN)).toBe(false);
    }
  });
});

describe("a holiday is the whole day on the schedule's clock", () => {
  test("in Los Angeles, from midnight to midnight there", () => {
    const shifts: Array<CalendarEvent> = resolve({
      layers: [
        aroundTheClockLayer({
          users: [ALICE],
          holidays: [CHRISTMAS_DAY],
          timezone: LOS_ANGELES,
        }),
      ],
      from: "2026-12-24 00:00",
      until: "2026-12-27 00:00",
      timezone: LOS_ANGELES,
    });

    expect(describeShifts(shifts, LOS_ANGELES)).toEqual([
      "alice Thu 2026-12-24 00:00 - Fri 2026-12-25 00:00",
      "alice Sat 2026-12-26 00:00 - Sun 2026-12-27 00:00",
    ]);
    expect(shifts[0]!.end.toISOString()).toBe("2026-12-25T08:00:00.000Z");
  });

  test("on the day the clocks spring forward: 23 hours off", () => {
    const shifts: Array<CalendarEvent> = resolve({
      layers: [
        aroundTheClockLayer({
          users: [ALICE],
          holidays: [{ startsOn: "2026-03-29", endsOn: "2026-03-29" }],
          timezone: COPENHAGEN,
        }),
      ],
      from: "2026-03-28 12:00",
      until: "2026-03-30 12:00",
    });

    expect(describeShifts(shifts)).toEqual([
      "alice Sat 2026-03-28 12:00 - Sun 2026-03-29 00:00",
      "alice Mon 2026-03-30 00:00 - 12:00",
    ]);
    expect(shifts[1]!.start.getTime() - shifts[0]!.end.getTime()).toBe(
      23 * 60 * 60 * 1000,
    );
  });

  test("on the day they fall back: 25 hours off", () => {
    const shifts: Array<CalendarEvent> = resolve({
      layers: [
        aroundTheClockLayer({
          users: [ALICE],
          holidays: [{ startsOn: "2026-10-25", endsOn: "2026-10-25" }],
          timezone: COPENHAGEN,
        }),
      ],
      from: "2026-10-24 12:00",
      until: "2026-10-26 12:00",
    });

    expect(describeShifts(shifts)).toEqual([
      "alice Sat 2026-10-24 12:00 - Sun 2026-10-25 00:00",
      "alice Mon 2026-10-26 00:00 - 12:00",
    ]);
    expect(shifts[1]!.start.getTime() - shifts[0]!.end.getTime()).toBe(
      25 * 60 * 60 * 1000,
    );
  });

  test("holidays that meet are one stretch off: 24 to 26 December", () => {
    const shifts: Array<CalendarEvent> = resolve({
      layers: [
        aroundTheClockLayer({
          users: [ALICE],
          holidays: [
            { startsOn: "2026-12-26", endsOn: "2026-12-26" },
            { startsOn: "2026-12-24", endsOn: "2026-12-25" },
          ],
          timezone: COPENHAGEN,
        }),
      ],
      from: "2026-12-23 12:00",
      until: "2026-12-28 00:00",
    });

    expect(describeShifts(shifts)).toEqual([
      "alice Wed 2026-12-23 12:00 - Thu 2026-12-24 00:00",
      "alice Sun 2026-12-27 00:00 - Mon 2026-12-28 00:00",
    ]);
  });

  test("a layer with no holidays is exactly what it was", () => {
    const layer: LayerProps = officeLayer({ users: [ALICE, BOB] });

    const window: { from: string; until: string } = {
      from: "2026-12-01 00:00",
      until: "2027-01-15 00:00",
    };

    const before: Array<string> = describeShifts(
      resolve({ layers: [layer], ...window }),
    );

    expect(
      describeShifts(
        resolve({ layers: [{ ...layer, holidays: [] }], ...window }),
      ),
    ).toEqual(before);
  });
});

describe("the calendar feed's coverage gaps", () => {
  test("a layer off on a holiday never meant to cover it: no gap is reported", () => {
    const envelope: CoverageEnvelopeResult =
      OnCallCalendarFeedUtil.computeCoverageEnvelope({
        layers: [
          officeLayer({ users: [ALICE, BOB], holidays: [CHRISTMAS_DAY] }),
        ],
        windowStart: tzInstant("2026-12-21 00:00", COPENHAGEN),
        windowEnd: tzInstant("2026-12-28 00:00", COPENHAGEN),
      });

    expect(envelope.segments).toHaveLength(4);

    for (const segment of envelope.segments) {
      const day: string = moment
        .tz(segment.start, COPENHAGEN)
        .format("YYYY-MM-DD");

      expect(day).not.toBe("2026-12-25");
    }

    expect(
      envelope.segments.some((segment: TimeSegment): boolean => {
        return (
          moment.tz(segment.start, COPENHAGEN).format("YYYY-MM-DD HH:mm") ===
          "2026-12-24 08:00"
        );
      }),
    ).toBe(true);
  });
});
