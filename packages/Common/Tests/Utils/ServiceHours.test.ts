import { describe, expect, test } from "@jest/globals";
import RestrictionTimes from "../../Types/OnCallDutyPolicy/RestrictionTimes";
import WorkingHours, {
  SimpleWorkingHours,
} from "../../Types/OnCallDutyPolicy/WorkingHours";
import {
  ServiceHoursOfRecord,
  getShareOfTimeCounted,
  isMeasuredInServiceHours,
  leavesOutHolidays,
} from "../../Utils/ServiceHours";

/*
 * SERVICE HOURS, AS THE PAGES READ THEM (#1599). The server works the figures
 * out; a page has to know whether it did so over service hours, and how much
 * of a week they are. A record without any, and one whose hours it cannot
 * read, is measured around the clock.
 */

const DETROIT: string = "America/Detroit";

const RETAIL: Array<SimpleWorkingHours> = [
  { days: [0, 1, 2, 3, 4, 5], from: "08:00", to: "20:00" },
  { days: [6], from: "09:00", to: "19:00" },
];

const during: (rows: Array<SimpleWorkingHours>) => ServiceHoursOfRecord = (
  rows: Array<SimpleWorkingHours>,
): ServiceHoursOfRecord => {
  return {
    serviceHours: WorkingHours.fromRows({ rows, timezone: DETROIT }),
    serviceHoursTimezone: DETROIT,
  };
};

const NEVER_READ: Array<[string, ServiceHoursOfRecord | null | undefined]> = [
  ["no record", undefined],
  ["a record that is not read yet", null],
  ["a record without hours", {}],
  ["no hours", { serviceHours: null, serviceHoursTimezone: DETROIT }],
  ["hours that never open", during([])],
  ["hours in no zone", { ...during(RETAIL), serviceHoursTimezone: null }],
  [
    "hours in a zone nobody knows",
    { ...during(RETAIL), serviceHoursTimezone: "Mars/Olympus" },
  ],
  [
    "hours of the kind None",
    {
      serviceHours: new RestrictionTimes(),
      serviceHoursTimezone: DETROIT,
    },
  ],
];

describe("whether a record is measured during service hours", () => {
  test("it is with hours in a zone, as the model holds them and as the API answers them", () => {
    const record: ServiceHoursOfRecord = during(RETAIL);

    expect(isMeasuredInServiceHours(record)).toBe(true);
    expect(
      isMeasuredInServiceHours({
        ...record,
        serviceHours: (record.serviceHours as RestrictionTimes).toJSON(),
      }),
    ).toBe(true);
  });

  test.each(NEVER_READ)(
    "it is not with %s, and then all of the time counts",
    (_what: string, record: ServiceHoursOfRecord | null | undefined) => {
      expect(isMeasuredInServiceHours(record)).toBe(false);
      expect(getShareOfTimeCounted(record)).toBe(1);
    },
  );
});

describe("how much of a week counts", () => {
  test.each([
    // Six days of twelve hours and one of ten.
    ["a shop", RETAIL, 82],
    ["an office", [{ days: [0, 1, 2, 3, 4], from: "09:00", to: "17:00" }], 40],
    // Friday's end on Saturday morning, and Sunday's on Monday's.
    ["nights", [{ days: [4, 6], from: "22:00", to: "06:00" }], 16],
    ["a whole day", [{ days: [2], from: "00:00", to: "00:00" }], 24],
    [
      "every hour",
      [{ days: [0, 1, 2, 3, 4, 5, 6], from: "00:00", to: "00:00" }],
      168,
    ],
    // An hour that is in two of the rows counts once.
    [
      "hours that overlap",
      [
        { days: [0], from: "09:00", to: "13:00" },
        { days: [0, 1], from: "12:00", to: "17:00" },
      ],
      13,
    ],
    // From Sunday evening over the end of the week, and Monday morning twice.
    [
      "hours over the end of the week",
      [
        { days: [6], from: "20:00", to: "08:00" },
        { days: [0], from: "06:00", to: "10:00" },
      ],
      14,
    ],
  ])("%s", (_what: string, rows: Array<SimpleWorkingHours>, hours: number) => {
    expect(getShareOfTimeCounted(during(rows))).toBeCloseTo(hours / 168, 10);
  });
});

describe("whether they leave out holidays", () => {
  test("by the calendar a record names, the one a form picked, or what the server says of it", () => {
    expect(leavesOutHolidays({})).toBe(false);
    expect(leavesOutHolidays({ serviceHoursHolidayCalendarId: null })).toBe(
      false,
    );
    expect(leavesOutHolidays({ serviceHoursHolidayCalendarId: "id" })).toBe(
      true,
    );
    expect(leavesOutHolidays({ serviceHoursHolidayCalendar: "id" })).toBe(true);
    expect(leavesOutHolidays({ serviceHoursExceptHolidays: true })).toBe(true);
  });
});
