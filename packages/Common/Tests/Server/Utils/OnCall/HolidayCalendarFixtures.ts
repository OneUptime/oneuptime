import {
  calendar,
  event,
} from "../ScheduledMaintenance/ExternalCalendar/ExternalCalendarFixtures";

/*
 * Holiday calendars as the links people follow write them (#12639): a
 * public holiday calendar is all-day events, each day a date
 * (DTSTART;VALUE=DATE), the day after the last its DTEND - as Google
 * Calendar's "Holidays in Denmark" serves them. Read in the tests from
 * these strings, never from the network.
 */

// The day the suites read the calendars on: 1 December 2026.
export const HOLIDAYS_READ_AT: Date = new Date("2026-12-01T09:00:00.000Z");

function allDay(data: {
  uid: string;
  summary?: string | undefined;
  first: string;
  dayAfterLast: string;
  extra?: Array<string> | undefined;
}): Array<string> {
  return event({
    uid: `${data.uid}@holidays.tests.oneuptime.com`,
    summary: data.summary,
    start: `;VALUE=DATE:${data.first}`,
    end: `;VALUE=DATE:${data.dayAfterLast}`,
    extra: data.extra,
  });
}

// Denmark's holidays from December 2026 into 2027, and Constitution Day every year.
export const DANISH_HOLIDAYS_CALENDAR: string = calendar(
  [
    ...allDay({
      uid: "juleaftensdag-2026",
      summary: "Juleaftensdag",
      first: "20261224",
      dayAfterLast: "20261225",
    }),
    ...allDay({
      uid: "juledag-2026",
      summary: "Juledag",
      first: "20261225",
      dayAfterLast: "20261226",
    }),
    ...allDay({
      uid: "anden-juledag-2026",
      summary: "2. juledag",
      first: "20261226",
      dayAfterLast: "20261227",
    }),
    ...allDay({
      uid: "nytaarsaftensdag-2026",
      summary: "Nytårsaftensdag",
      first: "20261231",
      dayAfterLast: "20270101",
    }),
    ...allDay({
      uid: "nytaarsdag-2027",
      summary: "Nytårsdag",
      first: "20270101",
      dayAfterLast: "20270102",
    }),
    ...allDay({
      uid: "skaertorsdag-2027",
      summary: "Skærtorsdag",
      first: "20270325",
      dayAfterLast: "20270326",
    }),
    ...allDay({
      uid: "langfredag-2027",
      summary: "Langfredag",
      first: "20270326",
      dayAfterLast: "20270327",
    }),
    // A time of day is a reminder, not a day off: left out.
    ...event({
      uid: "sommertid-2027@holidays.tests.oneuptime.com",
      summary: "Sommertid begynder",
      start: ":20270328T010000Z",
      end: ":20270328T020000Z",
    }),
    // Every 5 June: the 2026 one is before the window read, the 2027 one in it.
    ...allDay({
      uid: "grundlovsdag",
      summary: "Grundlovsdag",
      first: "20260605",
      dayAfterLast: "20260606",
      extra: ["RRULE:FREQ=YEARLY"],
    }),
  ],
  [
    "X-WR-CALNAME:Helligdage i Danmark",
    "X-WR-TIMEZONE:Europe/Copenhagen",
  ],
);

// The holidays a read of it on HOLIDAYS_READ_AT keeps, in order.
export const DANISH_HOLIDAYS: Array<{
  name: string;
  startsOn: string;
  endsOn: string;
}> = [
  { name: "Juleaftensdag", startsOn: "2026-12-24", endsOn: "2026-12-24" },
  { name: "Juledag", startsOn: "2026-12-25", endsOn: "2026-12-25" },
  { name: "2. juledag", startsOn: "2026-12-26", endsOn: "2026-12-26" },
  { name: "Nytårsaftensdag", startsOn: "2026-12-31", endsOn: "2026-12-31" },
  { name: "Nytårsdag", startsOn: "2027-01-01", endsOn: "2027-01-01" },
  { name: "Skærtorsdag", startsOn: "2027-03-25", endsOn: "2027-03-25" },
  { name: "Langfredag", startsOn: "2027-03-26", endsOn: "2027-03-26" },
  { name: "Grundlovsdag", startsOn: "2027-06-05", endsOn: "2027-06-05" },
];

/*
 * A company's own calendar: a shutdown of several days, a day with no name
 * (a private event), and the same day twice.
 */
export const COMPANY_DAYS_CALENDAR: string = calendar([
  ...allDay({
    uid: "shutdown-2026",
    summary: "Year-end shutdown",
    first: "20261228",
    dayAfterLast: "20270101",
  }),
  ...allDay({
    uid: "private-2027",
    first: "20270215",
    dayAfterLast: "20270216",
  }),
  ...allDay({
    uid: "offsite-2027-a",
    summary: "  Team offsite  ",
    first: "20270402",
    dayAfterLast: "20270403",
  }),
  ...allDay({
    uid: "offsite-2027-b",
    summary: "Team offsite",
    first: "20270402",
    dayAfterLast: "20270403",
  }),
]);
