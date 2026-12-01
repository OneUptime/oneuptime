import {
  CalendarDayCell,
  DEFAULT_MINUTE_STEP,
  HourOption,
  MINUTE_STEP_OPTIONS,
  MonthNameOption,
  WallClockDateTime,
  WeekdayHeader,
  buildCalendarMonthGrid,
  formatAccessibleDayLabel,
  formatLocalizedInteger,
  formatMonthYearHeading,
  formatPaddedClockUnit,
  formatSelectedPreview,
  formatWallClockForInput,
  getCurrentWallClock,
  getDaysInMonth,
  getHourOptions,
  getInitialMinuteStep,
  getLocalizedMonthNames,
  getLocalizedWeekdayHeaders,
  getMinuteOptions,
  getSecondOptions,
  getWallClockFromDate,
  getWeekStartDay,
  hour12To24,
  hour24To12,
  isValidCalendarDate,
  parsePastedDateInput,
  parseWallClockFromDisplayValue,
  shiftCalendarDay,
  shiftCalendarMonth,
  wallClockToIsoString,
} from "../../../UI/Components/Input/DateTimePickerUtil";
import OneUptimeDate from "../../../Types/Date";
import {
  ENGLISH_DATE_LANGUAGE,
  setDateDisplayLanguage,
} from "../../../Types/DateLanguage";
import Timezone from "../../../Types/Timezone";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

beforeEach((): void => {
  OneUptimeDate.setUserTimezone(Timezone.UTC);
  setDateDisplayLanguage(ENGLISH_DATE_LANGUAGE);
});

afterEach((): void => {
  jest.restoreAllMocks();
  OneUptimeDate.setUserTimezone(null);
  setDateDisplayLanguage(ENGLISH_DATE_LANGUAGE);
});

describe("calendar date validation and month math", () => {
  test("validates leap years and rejects non-existent calendar dates", () => {
    expect(isValidCalendarDate(2024, 1, 29)).toBe(true); // 2024 is leap
    expect(isValidCalendarDate(2026, 1, 29)).toBe(false); // 2026 is not leap
    expect(isValidCalendarDate(2000, 1, 29)).toBe(true); // century divisible by 400
    expect(isValidCalendarDate(1900, 1, 29)).toBe(false); // century not divisible by 400
    expect(isValidCalendarDate(2026, 3, 30)).toBe(true); // April 30
    expect(isValidCalendarDate(2026, 3, 31)).toBe(false); // April 31
    expect(isValidCalendarDate(2026, -1, 1)).toBe(false);
    expect(isValidCalendarDate(2026, 12, 1)).toBe(false);
    expect(isValidCalendarDate(2026, 0, 0)).toBe(false);
    expect(isValidCalendarDate(0, 0, 1)).toBe(false);
    expect(isValidCalendarDate(10000, 0, 1)).toBe(false);
  });

  test("returns exact days per month across leap and non-leap years", () => {
    expect(getDaysInMonth(2026, 0)).toBe(31);
    expect(getDaysInMonth(2026, 1)).toBe(28);
    expect(getDaysInMonth(2024, 1)).toBe(29);
    expect(getDaysInMonth(2026, 3)).toBe(30);
    expect(getDaysInMonth(2026, 11)).toBe(31);
  });

  test("shifts days across month and year boundaries", () => {
    expect(shiftCalendarDay({ year: 2026, month: 11, day: 31 }, 1)).toEqual({
      year: 2027,
      month: 0,
      day: 1,
    });
    expect(shiftCalendarDay({ year: 2026, month: 0, day: 1 }, -1)).toEqual({
      year: 2025,
      month: 11,
      day: 31,
    });
    expect(shiftCalendarDay({ year: 2024, month: 1, day: 28 }, 1)).toEqual({
      year: 2024,
      month: 1,
      day: 29,
    });
  });

  test("shifts months and clamps day to the destination month length", () => {
    expect(shiftCalendarMonth({ year: 2026, month: 0, day: 31 }, 1)).toEqual({
      year: 2026,
      month: 1,
      day: 28,
    });
    expect(shiftCalendarMonth({ year: 2024, month: 0, day: 31 }, 1)).toEqual({
      year: 2024,
      month: 1,
      day: 29,
    });
    expect(shiftCalendarMonth({ year: 2026, month: 11, day: 15 }, 1)).toEqual({
      year: 2027,
      month: 0,
      day: 15,
    });
    expect(shiftCalendarMonth({ year: 2026, month: 0, day: 15 }, -1)).toEqual({
      year: 2025,
      month: 11,
      day: 15,
    });
  });

  test("builds a fixed 42-cell month grid respecting Sunday and Monday week starts", () => {
    // November 2026 starts on Sunday (Nov 1, 2026).
    const sundayStart: Array<CalendarDayCell> = buildCalendarMonthGrid({
      viewYear: 2026,
      viewMonth: 10,
      selected: { year: 2026, month: 10, day: 13 },
      today: { year: 2026, month: 10, day: 5 },
      weekStartsOn: 0,
    });

    expect(sundayStart).toHaveLength(42);
    expect(sundayStart[0]).toMatchObject({
      year: 2026,
      month: 10,
      day: 1,
      isCurrentMonth: true,
      isSelected: false,
      isToday: false,
    });
    expect(
      sundayStart.find((cell: CalendarDayCell): boolean => {
        return cell.isSelected;
      }),
    ).toMatchObject({ year: 2026, month: 10, day: 13 });
    expect(
      sundayStart.find((cell: CalendarDayCell): boolean => {
        return cell.isToday;
      }),
    ).toMatchObject({ year: 2026, month: 10, day: 5 });

    // With Monday-first, Nov 1 (Sunday) is preceded by Oct 26..31 (6 leading days).
    const mondayStart: Array<CalendarDayCell> = buildCalendarMonthGrid({
      viewYear: 2026,
      viewMonth: 10,
      selected: null,
      today: { year: 2026, month: 10, day: 5 },
      weekStartsOn: 1,
    });

    expect(mondayStart).toHaveLength(42);
    expect(mondayStart[0]).toMatchObject({
      year: 2026,
      month: 9,
      day: 26,
      isCurrentMonth: false,
    });
    expect(mondayStart[6]).toMatchObject({
      year: 2026,
      month: 10,
      day: 1,
      isCurrentMonth: true,
    });
  });
});

describe("minute intervals, hours, seconds, and 12h/24h conversion", () => {
  test("defaults to 15-minute increments and offers 15m, 5m, and 1m steps", () => {
    expect(DEFAULT_MINUTE_STEP).toBe(15);
    expect(MINUTE_STEP_OPTIONS).toEqual([15, 5, 1]);
    expect(getMinuteOptions(15)).toEqual([0, 15, 30, 45]);
    expect(getMinuteOptions(5)).toEqual([
      0, 5, 10, 15, 20, 25, 30, 35, 40, 45, 50, 55,
    ]);
    const oneMinute: Array<number> = getMinuteOptions(1);
    expect(oneMinute).toHaveLength(60);
    expect(oneMinute[0]).toBe(0);
    expect(oneMinute[59]).toBe(59);
  });

  test("generates 0..59 seconds", () => {
    const seconds: Array<number> = getSecondOptions();
    expect(seconds).toHaveLength(60);
    expect(seconds[0]).toBe(0);
    expect(seconds[59]).toBe(59);
  });

  test("writes 12-hour clock hours without leading zeros and 24-hour clock hours with leading zeros", () => {
    const hours12: Array<HourOption> = getHourOptions(true, "en");
    expect(
      hours12.map((h: HourOption): string => {
        return h.label;
      }),
    ).toEqual(["12", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11"]);

    const hours24: Array<HourOption> = getHourOptions(false, "en");
    expect(hours24).toHaveLength(24);
    expect(hours24[0]).toEqual({ value: 0, label: "00" });
    expect(hours24[5]).toEqual({ value: 5, label: "05" });
    expect(hours24[23]).toEqual({ value: 23, label: "23" });
  });

  test("writes Persian digits in fa and Latin digits in ar", () => {
    expect(formatLocalizedInteger(13, "fa")).toBe("۱۳");
    expect(formatPaddedClockUnit(5, "fa")).toBe("۰۵");
    expect(getHourOptions(false, "fa")[9]!.label).toBe("۰۹");

    expect(formatLocalizedInteger(13, "ar")).toBe("13");
    expect(formatPaddedClockUnit(5, "ar")).toBe("05");
  });

  test("converts every hour 0..23 cleanly between 24h and 12h AM/PM", () => {
    expect(hour24To12(0)).toEqual({ hour12: 12, isPM: false });
    expect(hour24To12(1)).toEqual({ hour12: 1, isPM: false });
    expect(hour24To12(11)).toEqual({ hour12: 11, isPM: false });
    expect(hour24To12(12)).toEqual({ hour12: 12, isPM: true });
    expect(hour24To12(13)).toEqual({ hour12: 1, isPM: true });
    expect(hour24To12(23)).toEqual({ hour12: 11, isPM: true });

    for (let h: number = 0; h < 24; h += 1) {
      const { hour12, isPM } = hour24To12(h);
      expect(hour12To24(hour12, isPM)).toBe(h);
    }
  });
});

describe("wall-clock parsing and timezone resolution", () => {
  test("parses display values for date, datetime-minute, and datetime-second", () => {
    expect(parseWallClockFromDisplayValue("2026-11-13")).toEqual({
      year: 2026,
      month: 10,
      day: 13,
      hours: 0,
      minutes: 0,
      seconds: 0,
    });
    expect(parseWallClockFromDisplayValue("2026-11-13T09:45")).toEqual({
      year: 2026,
      month: 10,
      day: 13,
      hours: 9,
      minutes: 45,
      seconds: 0,
    });
    expect(parseWallClockFromDisplayValue("2026-11-13T09:45:32.000")).toEqual({
      year: 2026,
      month: 10,
      day: 13,
      hours: 9,
      minutes: 45,
      seconds: 32,
    });

    expect(parseWallClockFromDisplayValue("")).toBeNull();
    expect(parseWallClockFromDisplayValue("2026-02-29T09:00")).toBeNull();
    expect(parseWallClockFromDisplayValue("2026-11-13T25:00")).toBeNull();
    expect(parseWallClockFromDisplayValue("invalid")).toBeNull();
  });

  test("formats wall-clock strings and resolves instants in the user timezone", () => {
    const parts: WallClockDateTime = {
      year: 2026,
      month: 10,
      day: 13,
      hours: 11,
      minutes: 15,
      seconds: 42,
    };

    expect(
      formatWallClockForInput(parts, {
        includeTime: false,
        includeSeconds: false,
      }),
    ).toBe("2026-11-13");
    expect(
      formatWallClockForInput(parts, {
        includeTime: true,
        includeSeconds: false,
      }),
    ).toBe("2026-11-13T11:15");
    expect(
      formatWallClockForInput(parts, {
        includeTime: true,
        includeSeconds: true,
      }),
    ).toBe("2026-11-13T11:15:42");

    // 11:15 in Asia/Kolkata (+05:30) is 05:45 UTC.
    OneUptimeDate.setUserTimezone(Timezone.AsiaKolkata);
    expect(
      wallClockToIsoString(parts, { includeTime: true, includeSeconds: false }),
    ).toBe("2026-11-13T05:45:00.000Z");
    expect(
      wallClockToIsoString(parts, { includeTime: true, includeSeconds: true }),
    ).toBe("2026-11-13T05:45:42.000Z");

    expect(getWallClockFromDate(new Date("2026-11-13T05:45:42.000Z"))).toEqual(
      parts,
    );
  });

  test("getCurrentWallClock strips seconds unless includeSeconds is true", () => {
    jest
      .spyOn(OneUptimeDate, "getCurrentDate")
      .mockReturnValue(new Date("2026-11-13T05:45:52.000Z"));
    OneUptimeDate.setUserTimezone(Timezone.AsiaKolkata);

    expect(getCurrentWallClock(false)).toEqual({
      year: 2026,
      month: 10,
      day: 13,
      hours: 11,
      minutes: 15,
      seconds: 0,
    });
    expect(getCurrentWallClock(true)).toEqual({
      year: 2026,
      month: 10,
      day: 13,
      hours: 11,
      minutes: 15,
      seconds: 52,
    });
  });
});

describe("locale formatting helpers", () => {
  test("chooses Sunday-first for English and Monday-first for German/French", () => {
    expect(getWeekStartDay("en")).toBe(0);
    expect(getWeekStartDay("de")).toBe(1);
    expect(getWeekStartDay("fr")).toBe(1);
  });

  test("returns 7 weekday headers, 12 month names, and accessible labels", () => {
    const enDays: Array<WeekdayHeader> = getLocalizedWeekdayHeaders("en", 0);
    expect(enDays).toHaveLength(7);
    expect(enDays[0]!.long).toBe("Sunday");

    const deDays: Array<WeekdayHeader> = getLocalizedWeekdayHeaders("de", 1);
    expect(deDays).toHaveLength(7);
    expect(deDays[0]!.long).toBe("Montag");

    // Persian has no short weekday abbreviations, so compact narrow headers prevent overlap.
    const faDays: Array<WeekdayHeader> = getLocalizedWeekdayHeaders("fa", 0);
    expect(faDays).toHaveLength(7);
    for (const day of faDays) {
      expect(day.short.length).toBeLessThanOrEqual(4);
      expect(day.long.length).toBeGreaterThan(0);
    }

    const enMonths: Array<MonthNameOption> = getLocalizedMonthNames("en");
    expect(enMonths).toHaveLength(12);
    expect(enMonths[10]!.long).toBe("November");

    expect(
      formatMonthYearHeading({ year: 2026, month: 10, language: "en" }),
    ).toContain("November");
    expect(
      formatAccessibleDayLabel({
        year: 2026,
        month: 10,
        day: 13,
        language: "en",
      }),
    ).toContain("November 13, 2026");
  });

  test("formats selected preview for date and datetime in 12h and 24h", () => {
    const parts: WallClockDateTime = {
      year: 2026,
      month: 10,
      day: 13,
      hours: 14,
      minutes: 30,
      seconds: 15,
    };

    expect(
      formatSelectedPreview({
        parts,
        includeTime: false,
        includeSeconds: false,
        use12HourFormat: false,
        language: "en",
      }),
    ).toContain("2026");

    expect(
      formatSelectedPreview({
        parts,
        includeTime: true,
        includeSeconds: false,
        use12HourFormat: false,
        language: "en",
      }),
    ).toContain("14:30");

    expect(
      formatSelectedPreview({
        parts,
        includeTime: true,
        includeSeconds: false,
        use12HourFormat: true,
        language: "en",
      }),
    ).toContain("2:30 PM");

    expect(
      formatSelectedPreview({
        parts,
        includeTime: true,
        includeSeconds: true,
        use12HourFormat: false,
        language: "en",
      }),
    ).toContain("14:30:15");
  });
});

describe("parsePastedDateInput", () => {
  test("parses ISO local date and date-time formats", () => {
    expect(
      parsePastedDateInput("2026-11-13T09:30", {
        includeTime: true,
        includeSeconds: false,
      }),
    ).toEqual({
      year: 2026,
      month: 10,
      day: 13,
      hours: 9,
      minutes: 30,
      seconds: 0,
    });

    expect(
      parsePastedDateInput("2026-11-13 2:45 PM", {
        includeTime: true,
        includeSeconds: false,
      }),
    ).toEqual({
      year: 2026,
      month: 10,
      day: 13,
      hours: 14,
      minutes: 45,
      seconds: 0,
    });

    // Drops seconds unless includeSeconds is true.
    expect(
      parsePastedDateInput("2026-11-13T09:30:45", {
        includeTime: true,
        includeSeconds: false,
      }),
    ).toEqual({
      year: 2026,
      month: 10,
      day: 13,
      hours: 9,
      minutes: 30,
      seconds: 0,
    });
    expect(
      parsePastedDateInput("2026-11-13T09:30:45", {
        includeTime: true,
        includeSeconds: true,
      }),
    ).toEqual({
      year: 2026,
      month: 10,
      day: 13,
      hours: 9,
      minutes: 30,
      seconds: 45,
    });
  });

  test("converts ISO timestamps with Z or offsets into the user timezone", () => {
    OneUptimeDate.setUserTimezone(Timezone.AsiaKolkata);

    expect(
      parsePastedDateInput("2026-11-13T05:45:12Z", {
        includeTime: true,
        includeSeconds: false,
      }),
    ).toEqual({
      year: 2026,
      month: 10,
      day: 13,
      hours: 11,
      minutes: 15,
      seconds: 0,
    });

    expect(
      parsePastedDateInput("2026-11-13T05:45:12Z", {
        includeTime: true,
        includeSeconds: true,
      }),
    ).toEqual({
      year: 2026,
      month: 10,
      day: 13,
      hours: 11,
      minutes: 15,
      seconds: 12,
    });

    expect(
      parsePastedDateInput("2026-11-13T07:45:00+02:00", {
        includeTime: true,
        includeSeconds: false,
      }),
    ).toEqual({
      year: 2026,
      month: 10,
      day: 13,
      hours: 11,
      minutes: 15,
      seconds: 0,
    });

    expect(
      parsePastedDateInput("2026-11-13 05:45 UTC", {
        includeTime: true,
        includeSeconds: false,
      }),
    ).toEqual({
      year: 2026,
      month: 10,
      day: 13,
      hours: 11,
      minutes: 15,
      seconds: 0,
    });
  });

  test("parses US slash and named-month date and date-time formats", () => {
    expect(
      parsePastedDateInput("11/13/2026, 9:30 AM", {
        includeTime: true,
        includeSeconds: false,
      }),
    ).toEqual({
      year: 2026,
      month: 10,
      day: 13,
      hours: 9,
      minutes: 30,
      seconds: 0,
    });

    expect(
      parsePastedDateInput("11/13/2026 12:00 AM", {
        includeTime: true,
        includeSeconds: false,
      }),
    ).toEqual({
      year: 2026,
      month: 10,
      day: 13,
      hours: 0,
      minutes: 0,
      seconds: 0,
    });

    expect(
      parsePastedDateInput("Nov 13, 2026, 2:15 PM", {
        includeTime: true,
        includeSeconds: false,
      }),
    ).toEqual({
      year: 2026,
      month: 10,
      day: 13,
      hours: 14,
      minutes: 15,
      seconds: 0,
    });

    expect(
      parsePastedDateInput("13 November 2026 16:45", {
        includeTime: true,
        includeSeconds: false,
      }),
    ).toEqual({
      year: 2026,
      month: 10,
      day: 13,
      hours: 16,
      minutes: 45,
      seconds: 0,
    });
  });

  test("preserves fallbackTime when pasting a date-only string into a datetime input", () => {
    expect(
      parsePastedDateInput("2026-12-25", {
        includeTime: true,
        includeSeconds: false,
        fallbackTime: { hours: 10, minutes: 30, seconds: 0 },
      }),
    ).toEqual({
      year: 2026,
      month: 11,
      day: 25,
      hours: 10,
      minutes: 30,
      seconds: 0,
    });

    expect(
      parsePastedDateInput("2026-12-25 14:30", {
        includeTime: false,
        includeSeconds: false,
      }),
    ).toEqual({
      year: 2026,
      month: 11,
      day: 25,
      hours: 0,
      minutes: 0,
      seconds: 0,
    });
  });

  test("rejects malformed or impossible dates and times", () => {
    const opts: { includeTime: boolean; includeSeconds: boolean } = {
      includeTime: true,
      includeSeconds: false,
    };
    expect(parsePastedDateInput("", opts)).toBeNull();
    expect(parsePastedDateInput("   ", opts)).toBeNull();
    expect(parsePastedDateInput("not a date", opts)).toBeNull();
    expect(parsePastedDateInput("2026-02-29 09:00", opts)).toBeNull();
    expect(parsePastedDateInput("2026-04-31 09:00", opts)).toBeNull();
    expect(parsePastedDateInput("2026-11-13 25:00", opts)).toBeNull();
    expect(parsePastedDateInput("2026-11-13 13:00 PM", opts)).toBeNull();
    expect(parsePastedDateInput("13/45/2026", opts)).toBeNull();
    expect(parsePastedDateInput("Foo 13, 2026", opts)).toBeNull();
    expect(parsePastedDateInput("2026-11-13T09:30:00+25:99", opts)).toBeNull();
    expect(parsePastedDateInput("2026-11-13T09:30:00+2400", opts)).toBeNull();
  });

  test("normalizes colon-less numeric offsets and fractional seconds in local ISO strings", () => {
    OneUptimeDate.setUserTimezone(Timezone.UTC);

    expect(
      parsePastedDateInput("2026-11-13T15:00:00+0530", {
        includeTime: true,
        includeSeconds: false,
      }),
    ).toEqual({
      year: 2026,
      month: 10,
      day: 13,
      hours: 9,
      minutes: 30,
      seconds: 0,
    });

    expect(
      parsePastedDateInput("2026-11-13T09:30:45.123", {
        includeTime: true,
        includeSeconds: true,
      }),
    ).toEqual({
      year: 2026,
      month: 10,
      day: 13,
      hours: 9,
      minutes: 30,
      seconds: 45,
    });

    expect(
      parsePastedDateInput("2026-11-13T09:30:45.123", {
        includeTime: true,
        includeSeconds: false,
      }),
    ).toEqual({
      year: 2026,
      month: 10,
      day: 13,
      hours: 9,
      minutes: 30,
      seconds: 0,
    });
  });

  test("supports unambiguous DD/MM/YYYY and locale-aware ambiguous slash dates", () => {
    // Unambiguous DD/MM/YYYY works regardless of language.
    expect(
      parsePastedDateInput("25/11/2026 14:30", {
        includeTime: true,
        includeSeconds: false,
        language: "en",
      }),
    ).toEqual({
      year: 2026,
      month: 10,
      day: 25,
      hours: 14,
      minutes: 30,
      seconds: 0,
    });

    // Ambiguous 05/11/2026 resolves as May 11 in US English and Nov 5 in German / UK English.
    expect(
      parsePastedDateInput("05/11/2026", {
        includeTime: false,
        includeSeconds: false,
        language: "en",
      }),
    ).toEqual({
      year: 2026,
      month: 4,
      day: 11,
      hours: 0,
      minutes: 0,
      seconds: 0,
    });

    expect(
      parsePastedDateInput("05/11/2026", {
        includeTime: false,
        includeSeconds: false,
        language: "de",
      }),
    ).toEqual({
      year: 2026,
      month: 10,
      day: 5,
      hours: 0,
      minutes: 0,
      seconds: 0,
    });

    expect(
      parsePastedDateInput("05/11/2026", {
        includeTime: false,
        includeSeconds: false,
        language: "en-GB",
      }),
    ).toEqual({
      year: 2026,
      month: 10,
      day: 5,
      hours: 0,
      minutes: 0,
      seconds: 0,
    });
  });
});

describe("getInitialMinuteStep", () => {
  test("picks 15m by default, 5m for 5-minute multiples, and 1m for exact minutes", () => {
    const base: WallClockDateTime = {
      year: 2026,
      month: 10,
      day: 13,
      hours: 9,
      minutes: 0,
      seconds: 0,
    };

    expect(getInitialMinuteStep(null)).toBe(15);
    expect(getInitialMinuteStep({ ...base, minutes: 0 })).toBe(15);
    expect(getInitialMinuteStep({ ...base, minutes: 15 })).toBe(15);
    expect(getInitialMinuteStep({ ...base, minutes: 30 })).toBe(15);
    expect(getInitialMinuteStep({ ...base, minutes: 45 })).toBe(15);
    expect(getInitialMinuteStep({ ...base, minutes: 5 })).toBe(5);
    expect(getInitialMinuteStep({ ...base, minutes: 25 })).toBe(5);
    expect(getInitialMinuteStep({ ...base, minutes: 55 })).toBe(5);
    expect(getInitialMinuteStep({ ...base, minutes: 7 })).toBe(1);
    expect(getInitialMinuteStep({ ...base, minutes: 59 })).toBe(1);
  });
});
