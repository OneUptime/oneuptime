import User from "../../../Models/DatabaseModels/User";
import CalendarEvent from "../../../Types/Calendar/CalendarEvent";
import DayOfWeek from "../../../Types/Day/DayOfWeek";
import EventInterval from "../../../Types/Events/EventInterval";
import { JSONObject } from "../../../Types/JSON";
import { LayerProps } from "../../../Types/OnCallDutyPolicy/Layer";
import RestrictionTimes, {
  RestrictionType,
  WeeklyResctriction,
} from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import ScheduleResolution from "../../../Types/OnCallDutyPolicy/ScheduleResolution";
import WeeklyWindowDays, {
  WindowOnClock,
  WindowTimeOnClock,
} from "../../../Types/OnCallDutyPolicy/WeeklyWindowDays";
import WorkingHours from "../../../Types/OnCallDutyPolicy/WorkingHours";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";
import { rotation, tzInstant, user } from "./CalendarFeedTestFixtures";
import { describe, expect, test } from "@jest/globals";
import moment from "moment-timezone";

/*
 * ONE READER OF WHERE A WEEKLY WINDOW IS (#11522).
 *
 * A schedule layer's active hours, an on-call rule's working hours and a
 * monitor criteria's active hours are the same weekly windows. #11455 held
 * a layer's to the days they name; the other two were read by another
 * reader (WorkingHours), with the same fault. Now all three read a window
 * by WeeklyWindowDays.readWindowOnClock, so:
 *
 *   - the reader itself: a time as the database, the API and the Dashboard
 *     hand it over, on a zone's clock, through both changes of the clocks;
 *   - the windows a write may send back unjudged (getWindowsHeldBefore):
 *     as stored, or moved to the zone the write gives the record;
 *   - working hours move to another zone as a schedule's windows do;
 *   - the schedule engine and working hours put every window at the same
 *     moments: a seeded sweep of windows dated anywhere, named anything, in
 *     six zones, checked instant by instant, over a quiet week and over
 *     the weeks the clocks change.
 */

const WARSAW: string = "Europe/Warsaw";
const NEW_YORK: string = "America/New_York";
const SYDNEY: string = "Australia/Sydney";
const KOLKATA: string = "Asia/Kolkata";
const CHATHAM: string = "Pacific/Chatham";
const UTC: string = "UTC";

const ZONES: ReadonlyArray<string> = [
  WARSAW,
  NEW_YORK,
  SYDNEY,
  KOLKATA,
  CHATHAM,
  UTC,
];

const DAYS: ReadonlyArray<DayOfWeek> = [
  DayOfWeek.Monday,
  DayOfWeek.Tuesday,
  DayOfWeek.Wednesday,
  DayOfWeek.Thursday,
  DayOfWeek.Friday,
  DayOfWeek.Saturday,
  DayOfWeek.Sunday,
];

const MINUTE_MS: number = 60 * 1000;

function dateTime(iso: string): JSONObject {
  return { _type: "DateTime", value: iso };
}

function weekly(windows: Array<WeeklyResctriction>): RestrictionTimes {
  const restriction: RestrictionTimes = new RestrictionTimes();
  restriction.restrictionType = RestrictionType.Weekly;
  restriction.dayRestrictionTimes = null;
  restriction.weeklyRestrictionTimes = windows;
  return restriction;
}

function onClock(date: Date, zone: string): string {
  return moment.tz(date, zone).format("dddd HH:mm");
}

describe("WeeklyWindowDays.readTime: a window's time, as every reader reads it", () => {
  test("a Date, its text and the database's {_type: DateTime} are the same moment", () => {
    const instant: Date = new Date("2026-01-12T08:00:00.000Z");

    for (const value of [
      instant,
      "2026-01-12T08:00:00.000Z",
      "2026-01-12T09:00:00+01:00",
      dateTime("2026-01-12T08:00:00.000Z"),
      { _type: "Date", value: "2026-01-12T08:00:00.000Z" },
    ]) {
      expect({
        value: value,
        read: WeeklyWindowDays.readTime(value)?.toISOString(),
      }).toEqual({ value: value, read: instant.toISOString() });
    }
  });

  test.each([
    ["a time of day alone", "09:00"],
    ["an empty text", ""],
    ["null", null],
    ["nothing", undefined],
    ["a number", 42],
    ["a list", ["2026-01-12T08:00:00.000Z"]],
    ["another kind of value", { _type: "ObjectID", value: "x" }],
    ["a date that is no date", new Date("not a date")],
    ["a value that says nothing", { _type: "DateTime" }],
  ])("%s is no date and time", (_name: string, value: unknown) => {
    expect(WeeklyWindowDays.readTime(value)).toBeNull();
  });
});

describe("WeeklyWindowDays.readTimeOnClock: a time on a zone's clock", () => {
  test("Monday 09:00 in Warsaw is Monday 09:00 there and Monday 03:00 in New York", () => {
    const time: Date = tzInstant("2026-01-12 09:00", WARSAW);

    expect(WeeklyWindowDays.readTimeOnClock(time, WARSAW)).toEqual({
      moment: time,
      day: DayOfWeek.Monday,
      dayIndex: 0,
      minuteOfDay: 9 * 60,
      minuteOfWeek: 9 * 60,
    } as WindowTimeOnClock);

    expect(WeeklyWindowDays.readTimeOnClock(time, NEW_YORK)).toEqual({
      moment: time,
      day: DayOfWeek.Monday,
      dayIndex: 0,
      minuteOfDay: 3 * 60,
      minuteOfWeek: 3 * 60,
    } as WindowTimeOnClock);
  });

  test("near midnight a time is on another day in another zone: Monday 00:30 in Warsaw is Sunday 23:30 in UTC", () => {
    const time: Date = tzInstant("2026-01-12 00:30", WARSAW);

    expect(WeeklyWindowDays.readTimeOnClock(time, WARSAW)?.day).toBe(
      DayOfWeek.Monday,
    );
    expect(WeeklyWindowDays.readTimeOnClock(time, UTC)).toMatchObject({
      day: DayOfWeek.Sunday,
      dayIndex: 6,
      minuteOfDay: 23 * 60 + 30,
      minuteOfWeek: 6 * 24 * 60 + 23 * 60 + 30,
    });
  });

  test("a time dated in winter and one dated in summer read 09:00 on the zone's clock alike, in Warsaw, New York and Sydney", () => {
    for (const zone of [WARSAW, NEW_YORK, SYDNEY]) {
      for (const date of ["2026-01-14 09:00", "2026-07-15 09:00"]) {
        expect({
          zone,
          date,
          read: WeeklyWindowDays.readTimeOnClock(tzInstant(date, zone), zone),
        }).toMatchObject({
          zone,
          date,
          read: {
            day: DayOfWeek.Wednesday,
            minuteOfDay: 9 * 60,
            minuteOfWeek: 2 * 24 * 60 + 9 * 60,
          },
        });
      }
    }
  });

  test("Sunday 23:59 is the last minute of the week", () => {
    expect(
      WeeklyWindowDays.readTimeOnClock(
        tzInstant("2026-01-18 23:59", KOLKATA),
        KOLKATA,
      )?.minuteOfWeek,
    ).toBe(7 * 24 * 60 - 1);
  });

  test("with no zone, the server's clock, as the engine reads a schedule without one", () => {
    const time: Date = new Date("2026-01-12T23:30:00.000Z");
    const server: moment.Moment = moment(time);

    expect(WeeklyWindowDays.readTimeOnClock(time, null)).toMatchObject({
      dayIndex: server.isoWeekday() - 1,
      minuteOfDay: server.hour() * 60 + server.minute(),
    });
    expect(WeeklyWindowDays.readTimeOnClock(time, "  ")).toMatchObject({
      dayIndex: server.isoWeekday() - 1,
    });
  });

  test("no date and time: null", () => {
    expect(WeeklyWindowDays.readTimeOnClock("09:00", WARSAW)).toBeNull();
  });
});

describe("WeeklyWindowDays.readWindowOnClock: both ends of a window", () => {
  test("Friday 17:00 to Monday 09:00 in New York, over the weekend", () => {
    const window: JSONObject = {
      startDay: DayOfWeek.Friday,
      endDay: DayOfWeek.Monday,
      startTime: dateTime(
        tzInstant("2026-01-16 17:00", NEW_YORK).toISOString(),
      ),
      endTime: dateTime(tzInstant("2026-01-19 09:00", NEW_YORK).toISOString()),
    };

    const read: WindowOnClock | null = WeeklyWindowDays.readWindowOnClock(
      window,
      NEW_YORK,
    );

    expect(read?.start).toMatchObject({
      day: DayOfWeek.Friday,
      minuteOfWeek: 4 * 24 * 60 + 17 * 60,
    });
    expect(read?.end).toMatchObject({
      day: DayOfWeek.Monday,
      minuteOfWeek: 9 * 60,
    });
  });

  test("a window an end of which is no date and time, or no window at all, is read as none", () => {
    expect(
      WeeklyWindowDays.readWindowOnClock(
        { startTime: dateTime("2026-01-12T08:00:00.000Z"), endTime: "17:00" },
        WARSAW,
      ),
    ).toBeNull();
    expect(WeeklyWindowDays.readWindowOnClock(null, WARSAW)).toBeNull();
    expect(WeeklyWindowDays.readWindowOnClock("Monday", WARSAW)).toBeNull();
  });

  test("the window's days are the days its times fall on: a Monday dated on a Wednesday is read on the Wednesday", () => {
    const read: WindowOnClock | null = WeeklyWindowDays.readWindowOnClock(
      {
        startDay: DayOfWeek.Monday,
        endDay: DayOfWeek.Monday,
        startTime: tzInstant("2026-01-07 09:00", WARSAW),
        endTime: tzInstant("2026-01-07 17:00", WARSAW),
      },
      WARSAW,
    );

    expect([read?.start.day, read?.end.day]).toEqual([
      DayOfWeek.Wednesday,
      DayOfWeek.Wednesday,
    ]);
  });
});

describe("WeeklyWindowDays.getWindowsHeldBefore: what a write may send back unjudged", () => {
  const stored: RestrictionTimes = weekly([
    {
      startDay: DayOfWeek.Monday,
      endDay: DayOfWeek.Monday,
      startTime: tzInstant("2026-01-12 01:00", WARSAW),
      endTime: tzInstant("2026-01-12 09:00", WARSAW),
    },
  ]);

  test("in the zone it is stored in: the windows as stored", () => {
    expect(
      WeeklyWindowDays.getWindowsHeldBefore({
        stored: stored,
        storedTimezone: WARSAW,
        timezone: ` ${WARSAW} `,
      }),
    ).toEqual(stored.weeklyRestrictionTimes);
  });

  test("the database's JSON is read as an instance is", () => {
    expect(
      WeeklyWindowDays.getWindowsHeldBefore({
        stored: stored.toDatabaseJSON(),
        storedTimezone: WARSAW,
        timezone: WARSAW,
      }),
    ).toHaveLength(1);
  });

  test("moved to another zone: as they are moved there, keeping their days and hours - as the Dashboard's form moves them", () => {
    const held: Array<WeeklyResctriction> =
      WeeklyWindowDays.getWindowsHeldBefore({
        stored: stored,
        storedTimezone: WARSAW,
        timezone: NEW_YORK,
      });

    expect(
      held.map((window: WeeklyResctriction): string => {
        return `${window.startDay} ${onClock(
          WeeklyWindowDays.readTime(window.startTime)!,
          NEW_YORK,
        )}`;
      }),
    ).toEqual(["Monday Monday 01:00"]);

    expect(held).toEqual(
      WorkingHours.moveToTimezone({
        hours: stored,
        fromTimezone: WARSAW,
        toTimezone: NEW_YORK,
      })!.weeklyRestrictionTimes,
    );
  });

  test.each([
    ["stored with no zone", { storedTimezone: null, timezone: WARSAW }],
    [
      "stored in a zone nobody knows",
      { storedTimezone: "Nowhere/Nothing", timezone: WARSAW },
    ],
    [
      "written in a zone nobody knows",
      { storedTimezone: WARSAW, timezone: "Nowhere/Nothing" },
    ],
  ])(
    "%s: none, as they were never read on a clock to be held to",
    (
      _name: string,
      zones: { storedTimezone: string | null; timezone: string },
    ) => {
      expect(
        WeeklyWindowDays.getWindowsHeldBefore({ stored: stored, ...zones }),
      ).toEqual([]);
    },
  );

  test("nothing stored, or nothing weekly: none", () => {
    const daily: RestrictionTimes = new RestrictionTimes();
    daily.restrictionType = RestrictionType.Daily;
    daily.dayRestrictionTimes = {
      startTime: tzInstant("2026-01-12 09:00", WARSAW),
      endTime: tzInstant("2026-01-12 17:00", WARSAW),
    };

    for (const value of [null, undefined, daily, { _type: "Nothing" }]) {
      expect(
        WeeklyWindowDays.getWindowsHeldBefore({
          stored: value as RestrictionTimes | null | undefined,
          storedTimezone: WARSAW,
          timezone: WARSAW,
        }),
      ).toEqual([]);
    }
  });
});

describe("working hours move to another zone as a schedule's windows do", () => {
  test("every window keeps its day and time of day, at the moments a schedule's move gives", () => {
    const hours: RestrictionTimes = WorkingHours.fromSimpleHours({
      days: [0, 2, 4, 6],
      from: "22:00",
      to: "06:30",
      timezone: WARSAW,
    });

    for (const to of ZONES) {
      const moved: RestrictionTimes = WorkingHours.moveToTimezone({
        hours: hours,
        fromTimezone: WARSAW,
        toTimezone: to,
      })!;

      expect(moved.weeklyRestrictionTimes).toEqual(
        WeeklyWindowDays.moveWindowsToTimezone(hours, WARSAW, to)
          .weeklyRestrictionTimes,
      );
      expect({
        to,
        simple: WorkingHours.toSimpleHours({ hours: moved, timezone: to }),
      }).toEqual({
        to,
        simple: { days: [0, 2, 4, 6], from: "22:00", to: "06:30" },
      });
    }
  });

  test("a time the new zone's clock skips keeps its day and time of day on another week: 02:30 on the Sunday New York springs forward", () => {
    const hours: RestrictionTimes = weekly([
      {
        startDay: DayOfWeek.Sunday,
        endDay: DayOfWeek.Sunday,
        startTime: tzInstant("2026-03-08 02:30", WARSAW),
        endTime: tzInstant("2026-03-08 06:00", WARSAW),
      },
    ]);

    const moved: RestrictionTimes = WorkingHours.moveToTimezone({
      hours: hours,
      fromTimezone: WARSAW,
      toTimezone: NEW_YORK,
    })!;

    expect(
      onClock(
        WeeklyWindowDays.readTime(moved.weeklyRestrictionTimes[0]!.startTime)!,
        NEW_YORK,
      ),
    ).toBe("Sunday 02:30");
    expect(WorkingHours.getSpans({ hours: moved, timezone: NEW_YORK })).toEqual(
      [{ days: [6], from: "02:30", to: "06:00", endsDaysLater: 0 }],
    );
  });
});

/*
 * THE SCHEDULE ENGINE AND WORKING HOURS PUT A WINDOW AT THE SAME MOMENTS.
 *
 * Each case is a restriction of one to three windows, each dated on any
 * week of 2026 at any minute and named any day - agreeing with its times
 * or not - read in one of six zones. The engine resolves a one-person layer
 * with it; working hours say, for the same zone, whether each instant is
 * inside. They must agree at every instant checked: every 20 minutes, 30
 * seconds past the minute so no instant is a window's own edge.
 *
 * Over the weeks the clocks change, a window's edges are kept from 05:00 to
 * 23:00, where no zone here changes its clocks: inside a skipped or a
 * repeated hour the two place an edge differently (the engine at the next
 * hour, working hours where its clock reads it), which is how each always
 * placed it and is not about days.
 */
const ALICE: User = user("alice");

function layerOf(zone: string, restriction: RestrictionTimes): LayerProps {
  return {
    users: [ALICE],
    startDateTimeOfLayer: tzInstant("2025-12-01 00:00", zone),
    handOffTime: tzInstant("2025-12-08 00:00", zone),
    rotation: rotation(EventInterval.Week, 1),
    restrictionTimes: restriction,
    timezone: zone,
    layerId: "layer",
  };
}

function engineShifts(
  zone: string,
  restriction: RestrictionTimes,
  from: Date,
  to: Date,
): Array<CalendarEvent> {
  return ScheduleResolution.resolve({
    layers: [layerOf(zone, restriction)],
    calendarStartDate: from,
    calendarEndDate: to,
    overrides: [],
  }).events;
}

function isOnCall(shifts: Array<CalendarEvent>, at: Date): boolean {
  return shifts.some((shift: CalendarEvent): boolean => {
    return (
      shift.start.getTime() <= at.getTime() &&
      at.getTime() < shift.end.getTime()
    );
  });
}

interface DrawnCase {
  zone: string;
  restriction: RestrictionTimes;
}

function drawCase(
  random: SeededRandom,
  options: { quietHoursOnly: boolean; zone?: string | undefined },
): DrawnCase {
  const zone: string = options.zone || ZONES[random(ZONES.length)]!;
  const windows: Array<WeeklyResctriction> = [];
  const count: number = 1 + random(3);

  // A minute of the day an edge may be at.
  const edgeMinute: () => number = (): number => {
    return options.quietHoursOnly ? 5 * 60 + random(18 * 60) : random(24 * 60);
  };

  for (let index: number = 0; index < count; index++) {
    // Any week of 2026, any day of it, for each end.
    const startDate: moment.Moment = moment
      .tz("2026-01-05 00:00", zone)
      .add(random(51) * 7 + random(7), "days")
      .add(edgeMinute(), "minutes");
    const endDate: moment.Moment = moment
      .tz("2026-01-05 00:00", zone)
      .add(random(51) * 7 + random(7), "days")
      .add(edgeMinute(), "minutes");

    windows.push({
      startDay: DAYS[random(7)]!,
      endDay: DAYS[random(7)]!,
      startTime: startDate.toDate(),
      endTime: endDate.toDate(),
    });
  }

  return { zone, restriction: weekly(windows) };
}

function disagreements(
  drawn: DrawnCase,
  from: string,
  days: number,
): Array<string> {
  const start: Date = tzInstant(from, drawn.zone);
  const end: Date = moment.tz(start, drawn.zone).add(days, "days").toDate();
  const shifts: Array<CalendarEvent> = engineShifts(
    drawn.zone,
    drawn.restriction,
    start,
    end,
  );
  const found: Array<string> = [];

  for (
    let at: number = start.getTime() + 30 * 1000;
    at < end.getTime();
    at += 20 * MINUTE_MS
  ) {
    const instant: Date = new Date(at);
    const engine: boolean = isOnCall(shifts, instant);
    const workingHours: boolean = WorkingHours.isWithin({
      hours: drawn.restriction,
      timezone: drawn.zone,
      at: instant,
    });

    if (engine !== workingHours) {
      found.push(
        `${drawn.zone} ${moment.tz(instant, drawn.zone).format("ddd YYYY-MM-DD HH:mm:ss")}: engine ${String(engine)}, working hours ${String(workingHours)}`,
      );
    }
  }

  return found;
}

describe("the schedule engine and working hours read every window alike", () => {
  test("a seeded sweep over a week the clocks change in no zone here", () => {
    const random: SeededRandom = seededRandom(11522);

    for (let index: number = 0; index < 60; index++) {
      const drawn: DrawnCase = drawCase(random, { quietHoursOnly: false });

      expect({
        case: index,
        disagreements: disagreements(drawn, "2026-01-19 00:00", 7),
      }).toEqual({ case: index, disagreements: [] });
    }
  });

  test.each([
    ["Warsaw springs forward", WARSAW, "2026-03-23 00:00", 1],
    ["Warsaw falls back", WARSAW, "2026-10-19 00:00", 2],
    ["New York springs forward", NEW_YORK, "2026-03-02 00:00", 3],
    ["New York falls back", NEW_YORK, "2026-10-26 00:00", 4],
    ["Sydney falls back", SYDNEY, "2026-03-30 00:00", 5],
    ["Sydney springs forward", SYDNEY, "2026-09-28 00:00", 6],
    ["Chatham falls back", CHATHAM, "2026-03-30 00:00", 7],
  ])(
    "a seeded sweep over the week %s",
    (_name: string, zone: string, weekStart: string, seed: number) => {
      const random: SeededRandom = seededRandom(1152200 + seed);

      for (let index: number = 0; index < 25; index++) {
        const drawn: DrawnCase = drawCase(random, {
          quietHoursOnly: true,
          zone: zone,
        });

        expect({
          case: index,
          disagreements: disagreements(drawn, weekStart, 7),
        }).toEqual({ case: index, disagreements: [] });
      }
    },
  );
});
