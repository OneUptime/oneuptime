import ExternalCalendarExpansion, {
  ExternalCalendarExpansionResult,
} from "../../../../Server/Utils/ScheduledMaintenance/ExternalCalendar/ExternalCalendarExpansion";
import HolidayCalendarUtil, {
  HOLIDAY_CALENDAR_REFRESH_INTERVAL_IN_MINUTES,
  HOLIDAY_CALENDAR_RETRY_AFTER_FAILURE_IN_MINUTES,
  HOLIDAY_DEFAULT_NAME,
  HOLIDAY_MAX_LENGTH_IN_DAYS,
  HOLIDAY_MAX_NAME_LENGTH,
  HOLIDAYS_PER_CALENDAR,
  HolidayCalendarEvent,
  HolidayDates,
  NamedHoliday,
} from "../../../../Types/OnCallDutyPolicy/HolidayCalendar";
import WorkingHours from "../../../../Types/OnCallDutyPolicy/WorkingHours";
import {
  COMPANY_DAYS_CALENDAR,
  DANISH_HOLIDAYS,
  DANISH_HOLIDAYS_CALENDAR,
  HOLIDAYS_READ_AT,
} from "./HolidayCalendarFixtures";
import { describe, expect, test } from "@jest/globals";
import moment from "moment-timezone";

/*
 * A HOLIDAY CALENDAR'S LINK, READ (#12639).
 *
 * A calendar of public holidays - Google's "Holidays in Denmark", a
 * government's, Outlook's - is read as the maintenance calendar's links
 * are (ExternalCalendarExpansion, the sandboxed iCalendar reader), and its
 * all-day events become the calendar's holidays
 * (HolidayCalendarUtil.fromCalendarEvents). These run the real reader on
 * calendars written as those servers write them (HolidayCalendarFixtures),
 * then hand what it kept to the working hours and the layers that read
 * holidays: no override, no holiday typed in, and nobody is paged on
 * Christmas Day.
 */

async function readHolidays(
  text: string,
  now: Date = HOLIDAYS_READ_AT,
): Promise<Array<NamedHoliday>> {
  const expanded: ExternalCalendarExpansionResult =
    await ExternalCalendarExpansion.expand(text, { now: now });

  if (!expanded.ok) {
    throw new Error(`The calendar was not read: ${expanded.error}`);
  }

  return HolidayCalendarUtil.fromCalendarEvents({
    events: expanded.events,
    today: moment.utc(now).format("YYYY-MM-DD"),
  }).holidays;
}

function allDay(data: {
  title: string;
  first: string;
  dayAfterLast: string;
}): HolidayCalendarEvent {
  return {
    title: data.title,
    startsAt: new Date(`${data.first}T00:00:00.000Z`),
    endsAt: new Date(`${data.dayAfterLast}T00:00:00.000Z`),
    isAllDay: true,
  };
}

describe("a public holiday calendar's link, read", () => {
  test("Denmark's holidays: each all-day event is a holiday, in order, a yearly one within the window read", async () => {
    expect(await readHolidays(DANISH_HOLIDAYS_CALENDAR)).toEqual(
      DANISH_HOLIDAYS,
    );
  });

  test("an event at a time of day is a reminder, not a day off", async () => {
    const holidays: Array<NamedHoliday> = await readHolidays(
      DANISH_HOLIDAYS_CALENDAR,
    );

    expect(
      holidays.some((holiday: NamedHoliday): boolean => {
        return holiday.name === "Sommertid begynder";
      }),
    ).toBe(false);
  });

  test("a company's days: a shutdown of several days ends on its last day, a nameless day is a Holiday, a day twice is one", async () => {
    expect(await readHolidays(COMPANY_DAYS_CALENDAR)).toEqual([
      {
        name: "Year-end shutdown",
        startsOn: "2026-12-28",
        endsOn: "2026-12-31",
      },
      {
        name: HOLIDAY_DEFAULT_NAME,
        startsOn: "2027-02-15",
        endsOn: "2027-02-15",
      },
      { name: "Team offsite", startsOn: "2027-04-02", endsOn: "2027-04-02" },
    ]);
  });

  test("read a year later, last year's holidays are gone and next year's are there", async () => {
    const holidays: Array<NamedHoliday> = await readHolidays(
      DANISH_HOLIDAYS_CALENDAR,
      new Date("2027-05-01T09:00:00.000Z"),
    );

    /*
     * The window read goes 90 days back and a year ahead: December's
     * holidays are behind it, and June 2028 beyond it.
     */
    expect(
      holidays.map((holiday: NamedHoliday): string => {
        return `${holiday.startsOn} ${holiday.name}`;
      }),
    ).toEqual([
      "2027-03-25 Skærtorsdag",
      "2027-03-26 Langfredag",
      "2027-06-05 Grundlovsdag",
    ]);
  });
});

describe("the holidays the link's events give", () => {
  test("an all-day event's day is its date, whatever its midnight is in another zone", () => {
    expect(
      HolidayCalendarUtil.fromCalendarEvents({
        events: [
          allDay({
            title: "Christmas Day",
            first: "2026-12-25",
            dayAfterLast: "2026-12-26",
          }),
        ],
        today: "2026-12-01",
      }),
    ).toEqual({
      holidays: [
        { name: "Christmas Day", startsOn: "2026-12-25", endsOn: "2026-12-25" },
      ],
      hasMore: false,
    });
  });

  test("an all-day event whose end is its start is one day", () => {
    expect(
      HolidayCalendarUtil.fromCalendarEvents({
        events: [
          {
            title: "Boxing Day",
            startsAt: new Date("2026-12-26T00:00:00.000Z"),
            endsAt: new Date("2026-12-26T00:00:00.000Z"),
            isAllDay: true,
          },
        ],
        today: "2026-12-01",
      }).holidays,
    ).toEqual([
      { name: "Boxing Day", startsOn: "2026-12-26", endsOn: "2026-12-26" },
    ]);
  });

  test("a name is trimmed and cut to its longest; an empty one is a Holiday", () => {
    const holidays: Array<NamedHoliday> =
      HolidayCalendarUtil.fromCalendarEvents({
        events: [
          allDay({
            title: `  ${"A".repeat(HOLIDAY_MAX_NAME_LENGTH + 20)}  `,
            first: "2027-01-01",
            dayAfterLast: "2027-01-02",
          }),
          allDay({
            title: "   ",
            first: "2027-01-02",
            dayAfterLast: "2027-01-03",
          }),
        ],
        today: "2026-12-01",
      }).holidays;

    expect(holidays[0]!.name).toBe("A".repeat(HOLIDAY_MAX_NAME_LENGTH));
    expect(holidays[1]!.name).toBe(HOLIDAY_DEFAULT_NAME);
  });

  test("an event longer than a holiday can be is left out", () => {
    expect(
      HolidayCalendarUtil.fromCalendarEvents({
        events: [
          allDay({
            title: "Sabbatical",
            first: "2026-01-01",
            dayAfterLast: moment
              .utc("2026-01-01")
              .add(HOLIDAY_MAX_LENGTH_IN_DAYS + 1, "days")
              .format("YYYY-MM-DD"),
          }),
          allDay({
            title: "A whole year",
            first: "2026-01-01",
            dayAfterLast: "2027-01-01",
          }),
        ],
        today: "2026-12-01",
      }).holidays,
    ).toEqual([
      { name: "A whole year", startsOn: "2026-01-01", endsOn: "2026-12-31" },
    ]);
  });

  test("two holidays on one day keep both names; the same name twice is one", () => {
    expect(
      HolidayCalendarUtil.fromCalendarEvents({
        events: [
          allDay({
            title: "Juledag",
            first: "2026-12-25",
            dayAfterLast: "2026-12-26",
          }),
          allDay({
            title: "Christmas Day",
            first: "2026-12-25",
            dayAfterLast: "2026-12-26",
          }),
          allDay({
            title: "Juledag",
            first: "2026-12-25",
            dayAfterLast: "2026-12-26",
          }),
        ],
        today: "2026-12-01",
      }).holidays,
    ).toEqual([
      { name: "Christmas Day", startsOn: "2026-12-25", endsOn: "2026-12-25" },
      { name: "Juledag", startsOn: "2026-12-25", endsOn: "2026-12-25" },
    ]);
  });

  test(`past ${HOLIDAYS_PER_CALENDAR} holidays, those not over yet are kept first, then the latest of the rest`, () => {
    const events: Array<HolidayCalendarEvent> = [];
    const first: moment.Moment = moment.utc("2020-01-01");

    // One a day from 2020: about six years before today, and some after it.
    for (let index: number = 0; index < HOLIDAYS_PER_CALENDAR + 300; index++) {
      const day: moment.Moment = first.clone().add(index, "days");

      events.push(
        allDay({
          title: `Day ${index}`,
          first: day.format("YYYY-MM-DD"),
          dayAfterLast: day.clone().add(1, "day").format("YYYY-MM-DD"),
        }),
      );
    }

    const today: string = "2022-12-01";
    const result: { holidays: Array<NamedHoliday>; hasMore: boolean } =
      HolidayCalendarUtil.fromCalendarEvents({ events, today });

    expect(result.hasMore).toBe(true);
    expect(result.holidays).toHaveLength(HOLIDAYS_PER_CALENDAR);

    // Every holiday from today on is kept.
    const lastDay: string = first
      .clone()
      .add(HOLIDAYS_PER_CALENDAR + 299, "days")
      .format("YYYY-MM-DD");

    expect(result.holidays[result.holidays.length - 1]!.startsOn).toBe(
      lastDay,
    );
    expect(
      result.holidays.some((holiday: NamedHoliday): boolean => {
        return holiday.startsOn === today;
      }),
    ).toBe(true);

    // The oldest are the ones left out, and the list is still in order.
    expect(result.holidays[0]!.startsOn > "2020-01-01").toBe(true);
    expect(
      result.holidays.every(
        (holiday: NamedHoliday, index: number): boolean => {
          return (
            index === 0 ||
            result.holidays[index - 1]!.startsOn <= holiday.startsOn
          );
        },
      ),
    ).toBe(true);
  });
});

describe("when a calendar's link is read again", () => {
  const readAt: Date = new Date("2026-12-01T09:00:00.000Z");

  test("a day after a read that worked", () => {
    expect(
      HolidayCalendarUtil.getNextReadAt({ readAt: readAt, failed: false }),
    ).toEqual(
      new Date(
        readAt.getTime() +
          HOLIDAY_CALENDAR_REFRESH_INTERVAL_IN_MINUTES * 60 * 1000,
      ),
    );
    expect(HOLIDAY_CALENDAR_REFRESH_INTERVAL_IN_MINUTES).toBe(24 * 60);
  });

  test("an hour after a read that failed", () => {
    expect(
      HolidayCalendarUtil.getNextReadAt({ readAt: readAt, failed: true }),
    ).toEqual(
      new Date(
        readAt.getTime() +
          HOLIDAY_CALENDAR_RETRY_AFTER_FAILURE_IN_MINUTES * 60 * 1000,
      ),
    );
    expect(HOLIDAY_CALENDAR_RETRY_AFTER_FAILURE_IN_MINUTES).toBe(60);
  });
});

describe("Denmark's holidays, read from the link, hold a working-hours page", () => {
  const COPENHAGEN: string = "Europe/Copenhagen";

  test("an alert on Thursday 24 December at 17:00 pages at 08:00 on Monday 28 December", async () => {
    const holidays: Array<HolidayDates> = await readHolidays(
      DANISH_HOLIDAYS_CALENDAR,
    );

    const nextStart: Date | null = WorkingHours.getNextStart({
      hours: WorkingHours.fromSimpleHours({
        days: [0, 1, 2, 3, 4],
        from: "08:00",
        to: "16:00",
        timezone: COPENHAGEN,
      }),
      timezone: COPENHAGEN,
      at: moment
        .tz("2026-12-24 17:00", "YYYY-MM-DD HH:mm", COPENHAGEN)
        .toDate(),
      holidays: holidays,
    });

    expect(
      nextStart
        ? moment.tz(nextStart, COPENHAGEN).format("ddd YYYY-MM-DD HH:mm")
        : null,
    ).toBe("Mon 2026-12-28 08:00");
  });
});
