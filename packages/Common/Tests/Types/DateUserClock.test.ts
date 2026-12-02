/** @timezone UTC */

import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import OneUptimeDate from "../../Types/Date";
import {
  forgetRememberedDateTexts,
  getDateLocale,
  setDateDisplayLanguage,
} from "../../Types/DateLanguage";
import Timezone from "../../Types/Timezone";
import {
  CLOCK_FORMATS,
  ClockFormat,
  UNSUPPORTED_USER_CLOCK_MESSAGE,
  getUserChosenClock,
  isTwelveHourClock,
  normalizeUserClockToStore,
  toClockFormat,
} from "../../Types/UserClock";
import { escapeRegExp } from "../../Utils/RegExpEscape";
import { SeededRandom, seededRandom } from "../Helpers/SeededRandom";

/*
 * A 12- OR 24-HOUR CLOCK OF THE READER'S OWN (#10304).
 *
 * Every time OneUptime draws follows the reader's clock, and that clock was
 * only ever the browser's: the one its resolved locale reports. Chromium
 * ignores macOS's and Windows' own "24-Hour Time" switch, so a US reader
 * with it on read "5:14 PM", and a German page in a US browser did too. A
 * person can now choose a clock in User Settings (User.clockFormat), which
 * the Dashboard hands OneUptimeDate (setUserClock):
 *
 *   - the clock they chose wins over the browser's, both ways;
 *   - Automatic (none) reads the browser's, as before;
 *   - the writers that keep a 24-hour clock of their own - a chart's axis,
 *     a long date nobody asked the reader's clock for - keep it on
 *     Automatic and follow a clock that was chosen;
 *   - a time written for a person away from their browser (an email) takes
 *     the clock they chose, else 12-hour on the server, as always.
 *
 * Each is checked in the reader's language: the 12-hour day period in the
 * language's own words ("오후", "午後", "م", "ب.ظ."), the hour without a
 * zero, and the 24-hour clock with one, right to left in Arabic and
 * Persian. The process and the reader are on UTC (the docblock above).
 */

// The issue's time: 5:14 in the afternoon, a 12-hour clock's "5:14 PM".
const AFTERNOON: Date = new Date("2025-11-05T17:14:00.000Z");

// A space, a no-break space or a narrow one: the same to a reader.
const ANY_SPACE: RegExp = /\s/g;
const DIGIT: RegExp = /\p{Nd}/gu;
// A time of day as written: its hour and its minutes, ":" or Danish's ".".
const TIME_OF_DAY: RegExp = /(\d{1,2})[:.](\d{2})/;

const spaced: (text: string) => string = (text: string): string => {
  return text.replace(ANY_SPACE, " ");
};

// Persian's and Arabic's digits as Latin ones, so one pattern reads them all.
const inLatinDigits: (text: string) => string = (text: string): string => {
  return text.replace(DIGIT, (digit: string): string => {
    const code: number = digit.codePointAt(0) || 0;

    if (code >= 0x06f0 && code <= 0x06f9) {
      return String(code - 0x06f0);
    }

    if (code >= 0x0660 && code <= 0x0669) {
      return String(code - 0x0660);
    }

    return digit;
  });
};

// The hour of the first time of day a text holds, as written: "5" or "17".
const hourOf: (text: string) => string = (text: string): string => {
  return inLatinDigits(text).match(TIME_OF_DAY)?.[1] || "";
};

/*
 * The word `language` writes for the afternoon on a 12-hour clock, as the
 * runtime's Intl writes it: "PM", "오후", "午後", "م", "ب.ظ.".
 */
const afternoonWordIn: (language: string) => string = (
  language: string,
): string => {
  return (
    new Intl.DateTimeFormat(getDateLocale(language), {
      hour: "numeric",
      hour12: true,
      timeZone: "UTC",
    })
      .formatToParts(AFTERNOON)
      .find((part: Intl.DateTimeFormatPart): boolean => {
        return part.type === "dayPeriod";
      })?.value || ""
  );
};

// The languages the checks below read: left to right and right to left.
const LANGUAGES: ReadonlyArray<string> = [
  "en",
  "de",
  "fr",
  "da",
  "ko",
  "ja",
  "zh-CN",
  "hi",
  "ar",
  "fa",
];

interface Writer {
  name: string;
  write: () => string;
}

/*
 * The writers that take the reader's clock when the caller names none:
 * the table's cell and its tooltip, a time in a schedule's zone, a time of
 * the day, the time range button.
 */
const READER_CLOCK_WRITERS: ReadonlyArray<Writer> = [
  {
    name: "getDateAsUserFriendlyLocalFormattedString",
    write: (): string => {
      return OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(AFTERNOON);
    },
  },
  {
    name: "getDateAsLocalShortDateTimeString",
    write: (): string => {
      return OneUptimeDate.getDateAsLocalShortDateTimeString(AFTERNOON);
    },
  },
  {
    name: "getDateAsFormattedStringInTimezone",
    write: (): string => {
      return OneUptimeDate.getDateAsFormattedStringInTimezone({
        date: AFTERNOON,
        timezone: Timezone.UTC,
      });
    },
  },
  {
    name: "getTimeStringInTimezone",
    write: (): string => {
      return OneUptimeDate.getTimeStringInTimezone(AFTERNOON, {
        timezone: Timezone.UTC,
      });
    },
  },
  {
    name: "getClockTimeString",
    write: (): string => {
      return OneUptimeDate.getClockTimeString(17, 14);
    },
  },
];

/*
 * The writers that keep a 24-hour clock until the reader chooses one: a
 * chart's axis ticks and the labels that read like them, and a long date
 * nobody asked the reader's clock for.
 */
const AXIS_CLOCK_WRITERS: ReadonlyArray<Writer> = [
  {
    name: "getLocalTimeString",
    write: (): string => {
      return OneUptimeDate.getLocalTimeString(AFTERNOON);
    },
  },
  {
    name: "getDateAsLocalDayMonthTimeString",
    write: (): string => {
      return OneUptimeDate.getDateAsLocalDayMonthTimeString(AFTERNOON);
    },
  },
  {
    name: "getDateAsLocalDayMonthHourString",
    write: (): string => {
      return OneUptimeDate.getDateAsLocalDayMonthHourString(AFTERNOON);
    },
  },
  {
    name: "getDateAsLocalFormattedString",
    write: (): string => {
      return OneUptimeDate.getDateAsLocalFormattedString(AFTERNOON);
    },
  },
  {
    name: "getDateAsFormattedString",
    write: (): string => {
      return OneUptimeDate.getDateAsFormattedString(AFTERNOON);
    },
  },
];

/*
 * Whether `word` stands beside a digit of `text`'s time: "5:14 م",
 * "午後5:14", "오후 5:14". Read beside the time, not anywhere: Arabic's
 * afternoon word is the letter "م", which November's name holds too.
 */
const isBesideTheTime: (text: string, word: string) => boolean = (
  text: string,
  word: string,
): boolean => {
  const escaped: string = escapeRegExp(word);

  return new RegExp(`\\d\\s*${escaped}|${escaped}\\s*\\d`, "u").test(
    inLatinDigits(spaced(text)),
  );
};

// Whether `text` reads 5:14 PM on a 12-hour clock in `language`.
const expectTwelveHour: (text: string, language: string) => void = (
  text: string,
  language: string,
): void => {
  expect(hourOf(text)).toBe("5");
  expect(isBesideTheTime(text, afternoonWordIn(language))).toBe(true);
};

// Whether `text` reads 17:14 on a 24-hour clock, with no day period.
const expectTwentyFourHour: (text: string, language: string) => void = (
  text: string,
  language: string,
): void => {
  expect(hourOf(text)).toBe("17");
  expect(isBesideTheTime(text, afternoonWordIn(language))).toBe(false);
};

beforeEach(() => {
  OneUptimeDate.setUserTimezone(Timezone.UTC);
});

afterEach(() => {
  OneUptimeDate.setUserClock(null);
  OneUptimeDate.setUserTimezone(null);
  setDateDisplayLanguage(null);
  forgetRememberedDateTexts();
});

describe("the clocks a person can choose", () => {
  test("12-hour and 24-hour, in the order User Profile offers them", () => {
    expect(CLOCK_FORMATS).toEqual(["12-hour", "24-hour"]);
    expect(Object.values(ClockFormat).sort()).toEqual(
      [...CLOCK_FORMATS].sort(),
    );
  });

  test.each<[unknown, ClockFormat | null]>([
    ["12-hour", ClockFormat.TwelveHour],
    ["24-hour", ClockFormat.TwentyFourHour],
    [" 24-HOUR ", ClockFormat.TwentyFourHour],
    ["12", ClockFormat.TwelveHour],
    ["24h", ClockFormat.TwentyFourHour],
    ["12 hour", ClockFormat.TwelveHour],
    ["24 Hours", ClockFormat.TwentyFourHour],
    ["", null],
    ["   ", null],
    [null, null],
    [undefined, null],
    ["13-hour", null],
    ["h23", null],
    ["Automatic", null],
    [24, null],
    [{ clock: "24-hour" }, null],
  ])("reads %p as %p", (value: unknown, clock: ClockFormat | null) => {
    expect(toClockFormat(value)).toBe(clock);
    expect(getUserChosenClock({ clockFormat: value as string })).toBe(clock);
  });

  test("a clock is stored as one of the two, empty as none, anything else refused", () => {
    expect(normalizeUserClockToStore("24h")).toBe(ClockFormat.TwentyFourHour);
    expect(normalizeUserClockToStore("12-hour")).toBe(ClockFormat.TwelveHour);
    expect(normalizeUserClockToStore("")).toBeNull();
    expect(normalizeUserClockToStore("  ")).toBeNull();
    expect(normalizeUserClockToStore(null)).toBeNull();
    expect(normalizeUserClockToStore(undefined)).toBeNull();
    expect(normalizeUserClockToStore("25-hour")).toBeUndefined();
    expect(normalizeUserClockToStore(12)).toBeUndefined();
    expect(normalizeUserClockToStore(true)).toBeUndefined();
  });

  test("the refusal names the clocks and says what empty means, as a sentence", () => {
    expect(UNSUPPORTED_USER_CLOCK_MESSAGE).toBe(
      "Time Format must be one of: 12-hour, 24-hour. Leave it empty for Automatic, which follows the browser.",
    );
  });

  test("12-hour is a 12-hour clock, 24-hour is not, and none says nothing", () => {
    expect(isTwelveHourClock(ClockFormat.TwelveHour)).toBe(true);
    expect(isTwelveHourClock(ClockFormat.TwentyFourHour)).toBe(false);
    expect(isTwelveHourClock(null)).toBeNull();
    expect(isTwelveHourClock(undefined)).toBeNull();
  });
});

describe("the reader's clock", () => {
  test("is Automatic until a clock is chosen, and again once it is cleared", () => {
    expect(OneUptimeDate.getUserClock()).toBeNull();

    OneUptimeDate.setUserClock(ClockFormat.TwentyFourHour);
    expect(OneUptimeDate.getUserClock()).toBe(ClockFormat.TwentyFourHour);

    OneUptimeDate.setUserClock(null);
    expect(OneUptimeDate.getUserClock()).toBeNull();
  });

  test("a saved value that is no clock is Automatic, never a broken page", () => {
    OneUptimeDate.setUserClock("25-hour");
    expect(OneUptimeDate.getUserClock()).toBeNull();

    OneUptimeDate.setUserClock("24h");
    expect(OneUptimeDate.getUserClock()).toBe(ClockFormat.TwentyFourHour);
  });

  test("a chosen clock wins over the browser's, both ways", () => {
    // This runtime's browser reads en-US: a 12-hour clock.
    expect(OneUptimeDate.getUserPrefers12HourFormat()).toBe(true);

    OneUptimeDate.setUserClock(ClockFormat.TwentyFourHour);
    expect(OneUptimeDate.getUserPrefers12HourFormat()).toBe(false);

    OneUptimeDate.setUserClock(ClockFormat.TwelveHour);
    expect(OneUptimeDate.getUserPrefers12HourFormat()).toBe(true);
  });
});

describe.each(LANGUAGES)("in %s", (language: string) => {
  beforeEach(() => {
    setDateDisplayLanguage(language);
  });

  describe.each(READER_CLOCK_WRITERS)(
    "$name, which takes the reader's clock",
    (writer: Writer) => {
      test("reads 5:14 PM in the language's own words once 12-hour is chosen", () => {
        OneUptimeDate.setUserClock(ClockFormat.TwelveHour);

        expectTwelveHour(writer.write(), language);
      });

      test("reads 17:14 once 24-hour is chosen, on a 12-hour browser", () => {
        OneUptimeDate.setUserClock(ClockFormat.TwentyFourHour);

        expectTwentyFourHour(writer.write(), language);
      });

      test("follows the browser on Automatic: 12-hour in this en-US runtime", () => {
        expectTwelveHour(writer.write(), language);
      });
    },
  );

  describe.each(AXIS_CLOCK_WRITERS)(
    "$name, which keeps a 24-hour clock until one is chosen",
    (writer: Writer) => {
      test("keeps 17:14 on Automatic, as it always wrote", () => {
        expectTwentyFourHour(writer.write(), language);
      });

      test("reads 5:14 PM once 12-hour is chosen", () => {
        OneUptimeDate.setUserClock(ClockFormat.TwelveHour);

        expectTwelveHour(writer.write(), language);
      });

      test("reads 17:14 once 24-hour is chosen", () => {
        OneUptimeDate.setUserClock(ClockFormat.TwentyFourHour);

        expectTwentyFourHour(writer.write(), language);
      });
    },
  );

  test("a caller that names its clock keeps it, whatever was chosen", () => {
    OneUptimeDate.setUserClock(ClockFormat.TwelveHour);

    expectTwentyFourHour(
      OneUptimeDate.getTimeStringInTimezone(AFTERNOON, {
        timezone: Timezone.UTC,
        use12HourFormat: false,
      }),
      language,
    );

    OneUptimeDate.setUserClock(ClockFormat.TwentyFourHour);

    expectTwelveHour(
      OneUptimeDate.getLocalTimeString(AFTERNOON, { use12HourFormat: true }),
      language,
    );
  });
});

describe("the conventions of each clock, as each language writes them", () => {
  test.each<[string, string, string]>([
    // [language, 12-hour, 24-hour]
    ["en", "Nov 5, 2025, 5:14 PM UTC", "Nov 5, 2025, 17:14 UTC"],
    ["de", "5. Nov. 2025, 5:14 PM UTC", "5. Nov. 2025, 17:14 UTC"],
    ["ko", "2025년 11월 5일 오후 5:14 UTC", "2025년 11월 5일 17:14 UTC"],
    ["ja", "2025年11月5日 午後5:14 UTC", "2025年11月5日 17:14 UTC"],
    // Danish's point between the hour and its minutes, on both clocks.
    ["da", "5. nov. 2025, 5.14 PM UTC", "5. nov. 2025, 17.14 UTC"],
  ])(
    "%s reads %p on a 12-hour clock and %p on a 24-hour one",
    (language: string, twelveHour: string, twentyFourHour: string) => {
      setDateDisplayLanguage(language);

      OneUptimeDate.setUserClock(ClockFormat.TwelveHour);
      expect(
        spaced(
          OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(AFTERNOON),
        ),
      ).toBe(twelveHour);

      OneUptimeDate.setUserClock(ClockFormat.TwentyFourHour);
      expect(
        spaced(
          OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(AFTERNOON),
        ),
      ).toBe(twentyFourHour);
    },
  );

  test("a 24-hour time keeps its zero, a 12-hour one has none", () => {
    const morning: Date = new Date("2025-11-05T05:14:00.000Z");

    OneUptimeDate.setUserClock(ClockFormat.TwentyFourHour);
    expect(OneUptimeDate.getLocalTimeString(morning)).toBe("05:14");

    OneUptimeDate.setUserClock(ClockFormat.TwelveHour);
    expect(OneUptimeDate.getLocalTimeString(morning)).toBe("5:14 AM");
  });

  test("an hour's axis label reads its hour on the clock chosen", () => {
    expect(OneUptimeDate.getDateAsLocalDayMonthHourString(AFTERNOON)).toBe(
      "05 Nov, 17:00",
    );

    OneUptimeDate.setUserClock(ClockFormat.TwelveHour);
    expect(OneUptimeDate.getDateAsLocalDayMonthHourString(AFTERNOON)).toBe(
      "05 Nov, 5:00 PM",
    );

    OneUptimeDate.setUserClock(ClockFormat.TwentyFourHour);
    expect(OneUptimeDate.getDateAsLocalDayMonthHourString(AFTERNOON)).toBe(
      "05 Nov, 17:00",
    );
  });

  test("an hour's axis label keeps :00 across a half-hour spring-forward boundary", () => {
    // Lord Howe Island jumps 02:00 -> 02:30 on 2026-10-04 (2026-10-03T15:30Z).
    const lordHoweSpringForward: Date = new Date("2026-10-03T15:30:00.000Z");

    OneUptimeDate.setUserTimezone(Timezone.AustraliaLord_Howe);

    expect(
      OneUptimeDate.getDateAsLocalDayMonthHourString(lordHoweSpringForward),
    ).toBe("04 Oct, 02:00");

    OneUptimeDate.setUserClock(ClockFormat.TwelveHour);
    expect(
      OneUptimeDate.getDateAsLocalDayMonthHourString(lordHoweSpringForward),
    ).toBe("04 Oct, 2:00 AM");

    OneUptimeDate.setUserClock(ClockFormat.TwentyFourHour);
    setDateDisplayLanguage("de");
    expect(
      spaced(
        OneUptimeDate.getDateAsLocalDayMonthHourString(lordHoweSpringForward),
      ),
    ).toContain("02:00");
  });
});

describe("right to left", () => {
  test("Arabic writes its afternoon word after Latin digits, and 17:14 with none", () => {
    setDateDisplayLanguage("ar");
    OneUptimeDate.setUserClock(ClockFormat.TwelveHour);

    const twelveHour: string = spaced(
      OneUptimeDate.getTimeStringInTimezone(AFTERNOON, {
        timezone: Timezone.UTC,
      }),
    );

    expect(twelveHour).toBe("5:14 م");

    OneUptimeDate.setUserClock(ClockFormat.TwentyFourHour);
    expect(
      spaced(
        OneUptimeDate.getTimeStringInTimezone(AFTERNOON, {
          timezone: Timezone.UTC,
        }),
      ),
    ).toBe("17:14");
  });

  test("Persian writes its own digits and its afternoon word on a 12-hour clock", () => {
    setDateDisplayLanguage("fa");
    OneUptimeDate.setUserClock(ClockFormat.TwelveHour);

    expect(
      spaced(
        OneUptimeDate.getTimeStringInTimezone(AFTERNOON, {
          timezone: Timezone.UTC,
        }),
      ),
    ).toBe("۵:۱۴ ب.ظ.");

    OneUptimeDate.setUserClock(ClockFormat.TwentyFourHour);
    expect(
      spaced(
        OneUptimeDate.getTimeStringInTimezone(AFTERNOON, {
          timezone: Timezone.UTC,
        }),
      ),
    ).toBe("۱۷:۱۴");
  });

  test("a whole Arabic date takes the turned comma before its 12-hour time", () => {
    setDateDisplayLanguage("ar");
    OneUptimeDate.setUserClock(ClockFormat.TwelveHour);

    const text: string = spaced(
      OneUptimeDate.getDateAsFormattedStringInTimezone({
        date: AFTERNOON,
        timezone: Timezone.UTC,
        hideZone: true,
      }),
    );

    expect(text).toContain("، 5:14 م");
    expect(text).not.toContain(", ");
  });
});

describe("a time written for a person away from their browser", () => {
  test("takes the clock they chose", () => {
    expect(
      OneUptimeDate.getPrefers12HourFormatFor({
        clockFormat: ClockFormat.TwentyFourHour,
      }),
    ).toBe(false);
    expect(
      OneUptimeDate.getPrefers12HourFormatFor({
        clockFormat: ClockFormat.TwelveHour,
      }),
    ).toBe(true);
  });

  test("on Automatic takes this side's own clock: the browser's here", () => {
    expect(OneUptimeDate.getPrefers12HourFormatFor({ clockFormat: null })).toBe(
      true,
    );
    expect(OneUptimeDate.getPrefers12HourFormatFor(null)).toBe(true);
    expect(OneUptimeDate.getPrefers12HourFormatFor(undefined)).toBe(true);
    expect(
      OneUptimeDate.getPrefers12HourFormatFor({ clockFormat: "nonsense" }),
    ).toBe(true);
  });

  test("their own choice wins over the reader of the page that writes it", () => {
    OneUptimeDate.setUserClock(ClockFormat.TwelveHour);

    expect(
      OneUptimeDate.getPrefers12HourFormatFor({
        clockFormat: ClockFormat.TwentyFourHour,
      }),
    ).toBe(false);
  });

  test("writes their email's moment on it, in their zone", () => {
    const text: string =
      OneUptimeDate.getDateAsFormattedArrayInMultipleTimezones({
        date: AFTERNOON,
        timezones: [Timezone.AmericaNew_York],
        use12HourFormat: OneUptimeDate.getPrefers12HourFormatFor({
          clockFormat: ClockFormat.TwentyFourHour,
        }),
      }).join("");

    expect(spaced(text)).toBe("Nov 5, 2025, 12:14 EST");
  });
});

describe("every moment of a year, in every zone of the sweep", () => {
  const ZONES: ReadonlyArray<Timezone> = [
    Timezone.UTC,
    Timezone.AmericaNew_York,
    Timezone.AsiaKolkata,
    Timezone.AustraliaSydney,
    Timezone.AmericaLos_Angeles,
  ];

  test("takes the clock chosen: no zero and a day period on 12-hour, two digits and none on 24-hour", () => {
    const random: SeededRandom = seededRandom(10304);
    const start: number = Date.UTC(2026, 0, 1);
    const yearInMinutes: number = 365 * 24 * 60;

    for (let draw: number = 0; draw < 400; draw++) {
      const instant: Date = new Date(start + random(yearInMinutes) * 60_000);
      const zone: Timezone = ZONES[random(ZONES.length)]!;
      const hour: number = Number(
        new Intl.DateTimeFormat("en-GB", {
          hour: "2-digit",
          hourCycle: "h23",
          timeZone: zone,
        }).format(instant),
      );

      OneUptimeDate.setUserClock(ClockFormat.TwelveHour);
      const twelveHour: string = spaced(
        OneUptimeDate.getTimeStringInTimezone(instant, { timezone: zone }),
      );

      expect(twelveHour).toMatch(/^(?:[1-9]|1[0-2]):[0-5]\d (?:AM|PM)$/);
      expect(twelveHour.endsWith(hour < 12 ? "AM" : "PM")).toBe(true);
      expect(Number(hourOf(twelveHour)) % 12).toBe(hour % 12);

      OneUptimeDate.setUserClock(ClockFormat.TwentyFourHour);
      const twentyFourHour: string = spaced(
        OneUptimeDate.getTimeStringInTimezone(instant, { timezone: zone }),
      );

      expect(twentyFourHour).toMatch(/^(?:[01]\d|2[0-3]):[0-5]\d$/);
      expect(Number(hourOf(twentyFourHour))).toBe(hour);
    }
  });
});
