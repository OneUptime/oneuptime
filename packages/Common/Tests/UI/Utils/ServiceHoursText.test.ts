import { describe, expect, test } from "@jest/globals";
import WorkingHours from "../../../Types/OnCallDutyPolicy/WorkingHours";
import { HoursTextOptions } from "../../../UI/Utils/HoursText";
import {
  describeServiceHours,
  getServiceHoursNote,
} from "../../../UI/Utils/ServiceHoursText";
import { createTranslator } from "../../../UI/Utils/TranslateTemplate";
import { ServiceHoursOfRecord } from "../../../Utils/ServiceHours";

/*
 * WHAT A NUMBER SAYS OF THE HOURS IT IS MEASURED OVER (#1599): "Measured
 * during service hours: Mon–Sat 08:00–20:00; Sun 09:00–19:00
 * (America/Detroit)". Nothing at all is said of a record that is measured
 * around the clock. How the hours themselves read, in every language, is
 * OnCallRuleWorkingHoursText.test's.
 */

const ON_24: HoursTextOptions = {
  translator: createTranslator(undefined),
  use12HourFormat: false,
};

// As it reads: without the marks that keep a line from breaking.
const plain: (text: string | null) => string | null = (
  text: string | null,
): string | null => {
  return text === null ? null : text.replace(/[⁠⁨⁩]/g, "");
};

const SHOP: ServiceHoursOfRecord = {
  serviceHours: WorkingHours.fromRows({
    rows: [
      { days: [0, 1, 2, 3, 4, 5], from: "08:00", to: "20:00" },
      { days: [6], from: "09:00", to: "19:00" },
    ],
    timezone: "America/Detroit",
  }),
  serviceHoursTimezone: "America/Detroit",
};

describe("the service hours in words", () => {
  test("each group of days with its hours, and their zone", () => {
    expect(plain(describeServiceHours(SHOP, ON_24))).toBe(
      "Mon–Sat 08:00–20:00; Sun 09:00–19:00 (America/Detroit)",
    );
    expect(
      plain(describeServiceHours(SHOP, { ...ON_24, withTimezone: false })),
    ).toBe("Mon–Sat 08:00–20:00; Sun 09:00–19:00");
  });

  test("whole days say so by their times", () => {
    const record: ServiceHoursOfRecord = {
      serviceHours: WorkingHours.fromRows({
        rows: [{ days: [0, 1, 2, 3, 4], from: "00:00", to: "00:00" }],
        timezone: "Europe/Paris",
      }),
      serviceHoursTimezone: "Europe/Paris",
    };

    expect(plain(describeServiceHours(record, ON_24))).toBe(
      "Mon–Fri 00:00–00:00 (Europe/Paris)",
    );
  });

  test("that holidays are left out, and not whose", () => {
    for (const calendar of [
      { serviceHoursHolidayCalendarId: "5f0e0c2e" },
      { serviceHoursExceptHolidays: true },
    ]) {
      expect(plain(describeServiceHours({ ...SHOP, ...calendar }, ON_24))).toBe(
        "Mon–Sat 08:00–20:00; Sun 09:00–19:00 (America/Detroit), except on holidays",
      );
    }
  });
});

describe("the note beside a number", () => {
  test("is a sentence of its own, or the one a page has for it", () => {
    expect(plain(getServiceHoursNote(SHOP, ON_24))).toBe(
      "Measured during service hours: Mon–Sat 08:00–20:00; Sun 09:00–19:00 (America/Detroit)",
    );
    expect(plain(getServiceHoursNote(SHOP, ON_24, "Counted: {{hours}}"))).toBe(
      "Counted: Mon–Sat 08:00–20:00; Sun 09:00–19:00 (America/Detroit)",
    );
  });

  test("there is none of a record that is measured around the clock", () => {
    for (const record of [
      undefined,
      null,
      {},
      { serviceHoursTimezone: "America/Detroit" },
      { ...SHOP, serviceHoursTimezone: "Mars/Olympus" },
      // A calendar alone leaves nothing out.
      { serviceHoursHolidayCalendarId: "5f0e0c2e" },
    ]) {
      expect(getServiceHoursNote(record, ON_24)).toBeNull();
      expect(describeServiceHours(record, ON_24)).toBeNull();
    }
  });
});
