import HolidayCalendarUtil, {
  HOLIDAY_DATE_NOT_A_DATE_MESSAGE,
  HOLIDAY_ENDS_BEFORE_IT_STARTS_MESSAGE,
  HOLIDAY_MAX_LENGTH_IN_DAYS,
  HOLIDAY_TOO_LONG_MESSAGE,
  HolidayDates,
  HolidayPeriod,
} from "../../../Types/OnCallDutyPolicy/HolidayCalendar";
import StartAndEndTime from "../../../Types/Time/StartAndEndTime";
import { describe, expect, test } from "@jest/globals";
import moment from "moment-timezone";

/*
 * HOLIDAYS AS DAYS, AND AS TIME ON A CLOCK (#12639).
 *
 * A holiday is the days from its first to its last, read midnight to
 * midnight on the clock of whatever reads it. Every answer here is checked
 * on an explicit zone's clock, so the tests hold whatever zone the machine
 * running them is in.
 */

const COPENHAGEN: string = "Europe/Copenhagen";
const LOS_ANGELES: string = "America/Los_Angeles";

function at(wallClock: string, timezone: string): Date {
  return moment.tz(wallClock, "YYYY-MM-DD HH:mm", timezone).toDate();
}

function onClock(date: Date, timezone: string): string {
  return moment.tz(date, timezone).format("YYYY-MM-DD HH:mm");
}

function holiday(startsOn: string, endsOn?: string): HolidayDates {
  return { startsOn: startsOn, endsOn: endsOn || startsOn };
}

function describePeriods(
  periods: Array<HolidayPeriod>,
  timezone: string,
): Array<string> {
  return periods.map((period: HolidayPeriod): string => {
    return `${onClock(period.startsAt, timezone)} - ${onClock(period.endsAt, timezone)}`;
  });
}

describe("HolidayCalendarUtil.isDate", () => {
  test("a day that exists, written YYYY-MM-DD, is a date", () => {
    expect(HolidayCalendarUtil.isDate("2026-12-25")).toBe(true);
    expect(HolidayCalendarUtil.isDate("2028-02-29")).toBe(true);
  });

  test("anything else is not", () => {
    expect(HolidayCalendarUtil.isDate("2026-02-29")).toBe(false);
    expect(HolidayCalendarUtil.isDate("2026-13-01")).toBe(false);
    expect(HolidayCalendarUtil.isDate("2026-12-32")).toBe(false);
    expect(HolidayCalendarUtil.isDate("25-12-2026")).toBe(false);
    expect(HolidayCalendarUtil.isDate("2026-12-25T00:00:00.000Z")).toBe(false);
    expect(HolidayCalendarUtil.isDate("2026-1-5")).toBe(false);
    expect(HolidayCalendarUtil.isDate("")).toBe(false);
    expect(HolidayCalendarUtil.isDate(null)).toBe(false);
    expect(HolidayCalendarUtil.isDate(undefined)).toBe(false);
    expect(HolidayCalendarUtil.isDate(20261225)).toBe(false);
    expect(HolidayCalendarUtil.isDate(new Date())).toBe(false);
  });
});

describe("HolidayCalendarUtil.getProblem", () => {
  test("a holiday of one day, or of several, has none", () => {
    expect(HolidayCalendarUtil.getProblem({ startsOn: "2026-12-25" })).toBe(
      null,
    );
    expect(
      HolidayCalendarUtil.getProblem({
        startsOn: "2026-12-25",
        endsOn: "2026-12-25",
      }),
    ).toBe(null);
    expect(
      HolidayCalendarUtil.getProblem({
        startsOn: "2026-12-24",
        endsOn: "2026-12-26",
      }),
    ).toBe(null);
    expect(
      HolidayCalendarUtil.getProblem({ startsOn: "2026-12-25", endsOn: "" }),
    ).toBe(null);
    expect(
      HolidayCalendarUtil.getProblem({ startsOn: "2026-12-25", endsOn: null }),
    ).toBe(null);
  });

  test("days that are not days are refused, saying how to write them", () => {
    expect(HolidayCalendarUtil.getProblem({ startsOn: "25/12/2026" })).toBe(
      HOLIDAY_DATE_NOT_A_DATE_MESSAGE,
    );
    expect(
      HolidayCalendarUtil.getProblem({
        startsOn: "2026-12-25",
        endsOn: "tomorrow",
      }),
    ).toBe(HOLIDAY_DATE_NOT_A_DATE_MESSAGE);
    expect(HolidayCalendarUtil.getProblem({ startsOn: undefined })).toBe(
      HOLIDAY_DATE_NOT_A_DATE_MESSAGE,
    );
  });

  test("a holiday that ends before it starts is refused", () => {
    expect(
      HolidayCalendarUtil.getProblem({
        startsOn: "2026-12-26",
        endsOn: "2026-12-25",
      }),
    ).toBe(HOLIDAY_ENDS_BEFORE_IT_STARTS_MESSAGE);
  });

  test("a holiday may last a year, and no longer", () => {
    expect(
      HolidayCalendarUtil.getProblem({
        startsOn: "2028-01-01",
        endsOn: "2028-12-31",
      }),
    ).toBe(null);
    expect(
      HolidayCalendarUtil.getLengthInDays({
        startsOn: "2028-01-01",
        endsOn: "2028-12-31",
      }),
    ).toBe(HOLIDAY_MAX_LENGTH_IN_DAYS);
    expect(
      HolidayCalendarUtil.getProblem({
        startsOn: "2028-01-01",
        endsOn: "2029-01-01",
      }),
    ).toBe(HOLIDAY_TOO_LONG_MESSAGE);
  });
});

describe("HolidayCalendarUtil days", () => {
  test("days are counted on the calendar, whatever the clocks do", () => {
    expect(HolidayCalendarUtil.getLengthInDays(holiday("2026-12-25"))).toBe(1);
    // The clocks spring forward in Europe on 29 March 2026.
    expect(
      HolidayCalendarUtil.getLengthInDays(holiday("2026-03-28", "2026-03-30")),
    ).toBe(3);
    expect(HolidayCalendarUtil.addDays("2026-12-31", 1)).toBe("2027-01-01");
    expect(HolidayCalendarUtil.addDays("2028-03-01", -1)).toBe("2028-02-29");
  });

  test("the day a moment falls on is the zone's", () => {
    const moment_: Date = new Date("2026-12-25T07:30:00.000Z");

    expect(HolidayCalendarUtil.getDateAt(moment_, COPENHAGEN)).toBe(
      "2026-12-25",
    );
    expect(HolidayCalendarUtil.getDateAt(moment_, LOS_ANGELES)).toBe(
      "2026-12-24",
    );
  });
});

describe("HolidayCalendarUtil.getPeriods", () => {
  test("25 December is midnight to midnight in Copenhagen", () => {
    const periods: Array<HolidayPeriod> = HolidayCalendarUtil.getPeriods({
      holidays: [holiday("2026-12-25")],
      timezone: COPENHAGEN,
    });

    expect(describePeriods(periods, COPENHAGEN)).toEqual([
      "2026-12-25 00:00 - 2026-12-26 00:00",
    ]);
    expect(periods[0]!.startsAt.toISOString()).toBe("2026-12-24T23:00:00.000Z");
  });

  test("and midnight to midnight in Los Angeles, for a team there", () => {
    const periods: Array<HolidayPeriod> = HolidayCalendarUtil.getPeriods({
      holidays: [holiday("2026-12-25")],
      timezone: LOS_ANGELES,
    });

    expect(describePeriods(periods, LOS_ANGELES)).toEqual([
      "2026-12-25 00:00 - 2026-12-26 00:00",
    ]);
    expect(periods[0]!.startsAt.toISOString()).toBe("2026-12-25T08:00:00.000Z");
  });

  test("a holiday on the day the clocks spring forward lasts 23 hours", () => {
    const periods: Array<HolidayPeriod> = HolidayCalendarUtil.getPeriods({
      holidays: [holiday("2026-03-29")],
      timezone: COPENHAGEN,
    });

    expect(describePeriods(periods, COPENHAGEN)).toEqual([
      "2026-03-29 00:00 - 2026-03-30 00:00",
    ]);
    expect(periods[0]!.endsAt.getTime() - periods[0]!.startsAt.getTime()).toBe(
      23 * 60 * 60 * 1000,
    );
  });

  test("and one on the day they fall back lasts 25 hours", () => {
    const periods: Array<HolidayPeriod> = HolidayCalendarUtil.getPeriods({
      holidays: [holiday("2026-10-25")],
      timezone: COPENHAGEN,
    });

    expect(describePeriods(periods, COPENHAGEN)).toEqual([
      "2026-10-25 00:00 - 2026-10-26 00:00",
    ]);
    expect(periods[0]!.endsAt.getTime() - periods[0]!.startsAt.getTime()).toBe(
      25 * 60 * 60 * 1000,
    );
  });

  test("where the clocks change at midnight, the day starts when it first shows", () => {
    /*
     * Santiago springs forward at midnight on 6 September 2026: the clock
     * goes from 23:59:59 on the 5th to 01:00 on the 6th.
     */
    const periods: Array<HolidayPeriod> = HolidayCalendarUtil.getPeriods({
      holidays: [holiday("2026-09-06")],
      timezone: "America/Santiago",
    });

    expect(describePeriods(periods, "America/Santiago")).toEqual([
      "2026-09-06 01:00 - 2026-09-07 00:00",
    ]);
  });

  test("holidays that meet or overlap are one stretch, in order", () => {
    const periods: Array<HolidayPeriod> = HolidayCalendarUtil.getPeriods({
      holidays: [
        holiday("2027-01-01"),
        holiday("2026-12-26"),
        holiday("2026-12-24", "2026-12-25"),
        holiday("2026-12-25"),
        holiday("2026-12-31"),
      ],
      timezone: COPENHAGEN,
    });

    expect(describePeriods(periods, COPENHAGEN)).toEqual([
      "2026-12-24 00:00 - 2026-12-27 00:00",
      "2026-12-31 00:00 - 2027-01-02 00:00",
    ]);
  });

  test("only the holidays that touch the window, when one is given", () => {
    const holidays: Array<HolidayDates> = [
      holiday("2026-01-01"),
      holiday("2026-06-05"),
      holiday("2026-12-25"),
    ];

    expect(
      describePeriods(
        HolidayCalendarUtil.getPeriods({
          holidays: holidays,
          timezone: COPENHAGEN,
          from: at("2026-06-05 12:00", COPENHAGEN),
          until: at("2026-12-25 00:00", COPENHAGEN),
        }),
        COPENHAGEN,
      ),
    ).toEqual(["2026-06-05 00:00 - 2026-06-06 00:00"]);

    expect(
      describePeriods(
        HolidayCalendarUtil.getPeriods({
          holidays: holidays,
          timezone: COPENHAGEN,
          from: at("2026-06-06 00:00", COPENHAGEN),
        }),
        COPENHAGEN,
      ),
    ).toEqual(["2026-12-25 00:00 - 2026-12-26 00:00"]);
  });

  test("a holiday whose days are not days is left out", () => {
    const periods: Array<HolidayPeriod> = HolidayCalendarUtil.getPeriods({
      holidays: [
        { startsOn: "not a day", endsOn: "2026-12-25" },
        { startsOn: "2026-12-27", endsOn: "2026-12-26" },
        null as unknown as HolidayDates,
        { startsOn: "2026-12-25", endsOn: "" },
      ],
      timezone: COPENHAGEN,
    });

    // The one left reads as its first day alone.
    expect(describePeriods(periods, COPENHAGEN)).toEqual([
      "2026-12-25 00:00 - 2026-12-26 00:00",
    ]);
  });

  test("no holidays, no time off", () => {
    expect(
      HolidayCalendarUtil.getPeriods({ holidays: [], timezone: COPENHAGEN }),
    ).toEqual([]);
    expect(
      HolidayCalendarUtil.getPeriods({
        holidays: undefined,
        timezone: COPENHAGEN,
      }),
    ).toEqual([]);
  });

  test("a zone nobody knows reads on the machine's clock, as restriction times do", () => {
    const periods: Array<HolidayPeriod> = HolidayCalendarUtil.getPeriods({
      holidays: [holiday("2026-12-25")],
      timezone: "Not/AZone",
    });

    expect(periods).toHaveLength(1);
    expect(periods[0]!.startsAt.getTime()).toBe(
      moment("2026-12-25", "YYYY-MM-DD", true).valueOf(),
    );
  });
});

describe("HolidayCalendarUtil.getPeriodAt", () => {
  const periods: Array<HolidayPeriod> = HolidayCalendarUtil.getPeriods({
    holidays: [holiday("2026-12-25"), holiday("2026-12-31")],
    timezone: COPENHAGEN,
  });

  test("a moment from the first instant of a holiday to just before its end is in it", () => {
    expect(
      HolidayCalendarUtil.getPeriodAt(
        at("2026-12-25 00:00", COPENHAGEN),
        periods,
      ),
    ).toBe(periods[0]);
    expect(
      HolidayCalendarUtil.getPeriodAt(
        at("2026-12-25 23:59", COPENHAGEN),
        periods,
      ),
    ).toBe(periods[0]);
    expect(
      HolidayCalendarUtil.getPeriodAt(
        at("2026-12-31 12:00", COPENHAGEN),
        periods,
      ),
    ).toBe(periods[1]);
  });

  test("and one outside every holiday is in none", () => {
    expect(
      HolidayCalendarUtil.getPeriodAt(
        at("2026-12-24 23:59", COPENHAGEN),
        periods,
      ),
    ).toBe(null);
    expect(
      HolidayCalendarUtil.getPeriodAt(
        at("2026-12-26 00:00", COPENHAGEN),
        periods,
      ),
    ).toBe(null);
    expect(
      HolidayCalendarUtil.getPeriodAt(
        at("2027-01-01 00:00", COPENHAGEN),
        periods,
      ),
    ).toBe(null);
  });
});

describe("HolidayCalendarUtil.cutOut", () => {
  const periods: Array<HolidayPeriod> = HolidayCalendarUtil.getPeriods({
    holidays: [holiday("2026-12-25"), holiday("2026-12-31")],
    timezone: COPENHAGEN,
  });

  function time(from: string, to: string): StartAndEndTime {
    return { startTime: at(from, COPENHAGEN), endTime: at(to, COPENHAGEN) };
  }

  function describeTimes(times: Array<StartAndEndTime>): Array<string> {
    return times.map((value: StartAndEndTime): string => {
      return `${onClock(value.startTime, COPENHAGEN)} - ${onClock(value.endTime, COPENHAGEN)}`;
    });
  }

  test("a time no holiday touches is kept as it is", () => {
    const untouched: StartAndEndTime = time(
      "2026-12-24 08:00",
      "2026-12-24 16:00",
    );

    const kept: Array<StartAndEndTime> = HolidayCalendarUtil.cutOut(
      [untouched],
      periods,
    );

    expect(kept).toHaveLength(1);
    expect(kept[0]).toBe(untouched);
  });

  test("a time on a holiday is gone", () => {
    expect(
      HolidayCalendarUtil.cutOut(
        [time("2026-12-25 08:00", "2026-12-25 16:00")],
        periods,
      ),
    ).toEqual([]);
  });

  test("a time a holiday splits keeps the parts either side of it", () => {
    expect(
      describeTimes(
        HolidayCalendarUtil.cutOut(
          [time("2026-12-21 08:00", "2027-01-04 08:00")],
          periods,
        ),
      ),
    ).toEqual([
      "2026-12-21 08:00 - 2026-12-25 00:00",
      "2026-12-26 00:00 - 2026-12-31 00:00",
      "2027-01-01 00:00 - 2027-01-04 08:00",
    ]);
  });

  test("a time that starts or ends on a holiday keeps what is off it", () => {
    expect(
      describeTimes(
        HolidayCalendarUtil.cutOut(
          [
            time("2026-12-24 22:00", "2026-12-25 06:00"),
            time("2026-12-25 22:00", "2026-12-26 06:00"),
          ],
          periods,
        ),
      ),
    ).toEqual([
      "2026-12-24 22:00 - 2026-12-25 00:00",
      "2026-12-26 00:00 - 2026-12-26 06:00",
    ]);
  });

  test("with no holidays, the times are what they were", () => {
    const times: Array<StartAndEndTime> = [
      time("2026-12-25 08:00", "2026-12-25 16:00"),
    ];

    expect(HolidayCalendarUtil.cutOut(times, [])).toBe(times);
  });
});
