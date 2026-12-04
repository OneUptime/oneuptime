import { HolidayDates } from "../../../Types/OnCallDutyPolicy/HolidayCalendar";
import RestrictionTimes from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import WorkingHours from "../../../Types/OnCallDutyPolicy/WorkingHours";
import { describe, expect, test } from "@jest/globals";
import moment from "moment-timezone";

/*
 * WORKING HOURS THAT LEAVE OUT HOLIDAYS (#12639).
 *
 * An on-call rule that pages only during working hours can leave out the
 * holidays of a holiday calendar: a holiday is outside the hours, from
 * midnight to midnight on the hours' own clock. So an alert raised on
 * Thursday 24 December 2026 at 17:00 in Copenhagen, for Monday to Friday
 * 08:00 to 16:00 with 25 December a holiday, pages at 08:00 on Monday 28
 * December - not on Christmas Day. Every fixture is built and every answer
 * read on an explicit zone's clock.
 */

const COPENHAGEN: string = "Europe/Copenhagen";
const NEW_YORK: string = "America/New_York";

function at(wallClock: string, timezone: string): Date {
  return moment.tz(wallClock, "YYYY-MM-DD HH:mm", timezone).toDate();
}

function onClock(date: Date | null, timezone: string): string | null {
  return date ? moment.tz(date, timezone).format("ddd YYYY-MM-DD HH:mm") : null;
}

function day(startsOn: string, endsOn?: string): HolidayDates {
  return { startsOn: startsOn, endsOn: endsOn || startsOn };
}

function weekdays(
  from: string,
  to: string,
  timezone: string,
  days: Array<number> = [0, 1, 2, 3, 4],
): RestrictionTimes {
  return WorkingHours.fromSimpleHours({
    days: days,
    from: from,
    to: to,
    timezone: timezone,
  });
}

const OFFICE_HOURS: RestrictionTimes = weekdays("08:00", "16:00", COPENHAGEN);

function nextStart(data: {
  at: string;
  holidays?: Array<HolidayDates> | undefined;
  hours?: RestrictionTimes | undefined;
  timezone?: string | undefined;
}): string | null {
  const timezone: string = data.timezone || COPENHAGEN;

  return onClock(
    WorkingHours.getNextStart({
      hours: data.hours || OFFICE_HOURS,
      timezone: timezone,
      at: at(data.at, timezone),
      holidays: data.holidays,
    }),
    timezone,
  );
}

function isWithin(data: {
  at: string;
  holidays?: Array<HolidayDates> | undefined;
  hours?: RestrictionTimes | undefined;
  timezone?: string | undefined;
}): boolean {
  const timezone: string = data.timezone || COPENHAGEN;

  return WorkingHours.isWithin({
    hours: data.hours || OFFICE_HOURS,
    timezone: timezone,
    at: at(data.at, timezone),
    holidays: data.holidays,
  });
}

describe("a page held on Thursday 24 December at 17:00 in Copenhagen", () => {
  test("pages at 08:00 on Monday 28 December when 25 December is a holiday", () => {
    expect(
      nextStart({ at: "2026-12-24 17:00", holidays: [day("2026-12-25")] }),
    ).toBe("Mon 2026-12-28 08:00");
  });

  test("and at 08:00 on Christmas Day without the calendar", () => {
    expect(nextStart({ at: "2026-12-24 17:00" })).toBe("Fri 2026-12-25 08:00");
    expect(nextStart({ at: "2026-12-24 17:00", holidays: [] })).toBe(
      "Fri 2026-12-25 08:00",
    );
  });

  test("with Christmas and the New Year off, it pages on the first working day after each", () => {
    const holidays: Array<HolidayDates> = [
      day("2026-12-24", "2026-12-26"),
      day("2026-12-31"),
      day("2027-01-01"),
    ];

    expect(nextStart({ at: "2026-12-23 17:00", holidays: holidays })).toBe(
      "Mon 2026-12-28 08:00",
    );
    expect(nextStart({ at: "2026-12-30 16:30", holidays: holidays })).toBe(
      "Mon 2027-01-04 08:00",
    );
  });

  test("inside working hours on a working day, it pages right away", () => {
    expect(
      nextStart({ at: "2026-12-24 10:00", holidays: [day("2026-12-25")] }),
    ).toBe("Thu 2026-12-24 10:00");
  });
});

describe("a holiday is outside working hours", () => {
  test("10:00 on Christmas Day is outside them; on the 24th and the 28th, inside", () => {
    const holidays: Array<HolidayDates> = [day("2026-12-25")];

    expect(isWithin({ at: "2026-12-25 10:00", holidays: holidays })).toBe(
      false,
    );
    expect(isWithin({ at: "2026-12-25 10:00" })).toBe(true);
    expect(isWithin({ at: "2026-12-24 10:00", holidays: holidays })).toBe(true);
    expect(isWithin({ at: "2026-12-28 10:00", holidays: holidays })).toBe(true);
  });

  test("from its first moment to its last, on the hours' clock", () => {
    // Hours round the clock on weekdays, from 00:00 to 23:59.
    const allDay: RestrictionTimes = weekdays("00:00", "23:59", COPENHAGEN);
    const holidays: Array<HolidayDates> = [day("2026-12-25")];

    expect(
      isWithin({ at: "2026-12-24 23:58", holidays: holidays, hours: allDay }),
    ).toBe(true);
    expect(
      isWithin({ at: "2026-12-25 00:00", holidays: holidays, hours: allDay }),
    ).toBe(false);
    expect(
      isWithin({ at: "2026-12-25 23:58", holidays: holidays, hours: allDay }),
    ).toBe(false);
  });

  test("hours that run past midnight open again at the holiday's end, while they are open", () => {
    // 22:00 to 06:00, every night.
    const nights: RestrictionTimes = weekdays(
      "22:00",
      "06:00",
      COPENHAGEN,
      [0, 1, 2, 3, 4, 5, 6],
    );

    expect(
      isWithin({
        at: "2026-12-25 02:00",
        holidays: [day("2026-12-25")],
        hours: nights,
      }),
    ).toBe(false);

    // The night before the holiday is a working night until its midnight...
    expect(
      nextStart({
        at: "2026-12-24 23:00",
        holidays: [day("2026-12-25")],
        hours: nights,
      }),
    ).toBe("Thu 2026-12-24 23:00");

    // ...and the night of the 25th runs on into the 26th: open at midnight.
    expect(
      nextStart({
        at: "2026-12-25 02:00",
        holidays: [day("2026-12-25")],
        hours: nights,
      }),
    ).toBe("Sat 2026-12-26 00:00");
  });

  test("a holiday that is not a working day changes nothing", () => {
    // Saturday 26 December is outside Monday to Friday anyway.
    expect(
      nextStart({ at: "2026-12-25 17:00", holidays: [day("2026-12-26")] }),
    ).toBe("Mon 2026-12-28 08:00");
  });
});

describe("holidays on other clocks, and when the clocks change", () => {
  test("in New York, a holiday on the Monday after the clocks spring forward", () => {
    const hours: RestrictionTimes = weekdays("09:00", "17:00", NEW_YORK);

    // The clocks went forward on Sunday 8 March 2026; Monday 9 March is off.
    expect(
      nextStart({
        at: "2026-03-06 18:00",
        holidays: [day("2026-03-09")],
        hours: hours,
        timezone: NEW_YORK,
      }),
    ).toBe("Tue 2026-03-10 09:00");
  });

  test("in Copenhagen, a holiday on the Monday after the clocks fall back", () => {
    // The clocks went back on Sunday 25 October 2026.
    expect(
      nextStart({ at: "2026-10-23 16:00", holidays: [day("2026-10-26")] }),
    ).toBe("Tue 2026-10-27 08:00");
  });

  test("the same holiday is the hours' own day: 25 December in Los Angeles is not over at 08:00 in Copenhagen", () => {
    const losAngeles: string = "America/Los_Angeles";
    const hours: RestrictionTimes = weekdays("00:00", "23:59", losAngeles);

    expect(
      isWithin({
        at: "2026-12-25 23:00",
        holidays: [day("2026-12-25")],
        hours: hours,
        timezone: losAngeles,
      }),
    ).toBe(false);
  });
});

describe("holidays never hold a page for ever", () => {
  test("a summer shutdown of three weeks holds a page to the first working day after it", () => {
    expect(
      nextStart({
        at: "2026-07-03 17:00",
        holidays: [day("2026-07-06", "2026-07-24")],
      }),
    ).toBe("Mon 2026-07-27 08:00");
  });

  test("hours that never open stay that way: no holiday gives them a start", () => {
    expect(
      WorkingHours.getNextStart({
        hours: null,
        timezone: COPENHAGEN,
        at: at("2026-12-24 17:00", COPENHAGEN),
        holidays: [day("2026-12-25")],
      }),
    ).toBe(null);
  });

  test("a holiday whose days are not days is ignored", () => {
    expect(
      nextStart({
        at: "2026-12-24 17:00",
        holidays: [{ startsOn: "Christmas", endsOn: "Boxing Day" }],
      }),
    ).toBe("Fri 2026-12-25 08:00");
  });
});
