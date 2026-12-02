// UX rule: Docs/ux/README.md#numbers-dates-and-plurals
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { lineOf, readCallArguments } from "../Helpers/CallScan";

/*
 * A TIME IS WRITTEN ON THE READER'S CLOCK, NEVER ON ONE A PAGE PINS (#10304).
 *
 * A person chooses a 12- or 24-hour clock of their own in User Settings
 * (User.clockFormat, Types/UserClock), and the Dashboard hands it to
 * OneUptimeDate (setUserClock). Every writer then follows it: the ones
 * that take the reader's clock (getUserPrefers12HourFormat - their choice,
 * else the browser's), and the ones that keep a 24-hour clock of their own
 * until a reader chooses (getChosen12HourFormatOr: a chart's axis, a long
 * date nobody asked the reader's clock for). A page that pins a clock
 * itself skips the choice: a widget's hover title read "14:05:00" beside
 * its own "2:05 PM" for a reader who chose 12-hour, and a workflow's next
 * run "09:00 UTC" for them all.
 *
 * So in the front ends, and the Common code they share, a time's clock is
 * never
 *   - a literal: use12HourFormat: true or false (or use12HourClock), or a
 *     long date's third argument given as one -
 *     getDateAsLocalFormattedString(date, false, false);
 *   - a pinned Intl clock: hour12: true or false, hourCycle "h12" or "h23"
 *     in a writing options object, or getHourOption(true) or (false);
 *   - a custom pattern that writes a clock (format: "HH:mm") handed to
 *     getDateAsCustomFormattedStringInTimezone;
 *   - the browser's clock read for itself (resolvedOptions().hour12 or
 *     .hourCycle): OneUptimeDate reads it, after the reader's choice.
 * Leave the clock out, or hand the writer a clock you were handed. The
 * writers themselves (Common/Types/Date.ts and DateLanguage.ts) decide it
 * for everyone else.
 *
 * Today's exceptions are listed below, each with its reason, and the list
 * only shrinks: an exception that is no longer in its file fails too.
 */

const REPOSITORY: string = path.resolve(__dirname, "..", "..", "..", "..");

/*
 * The front ends, and the Common code they draw words with - the ones
 * DatesWrittenByOneHelperGuard reads. The server's own messages are read by
 * TimesInAPersonsZoneOnTheirClockGuard.
 */
const SCANNED_DIRECTORIES: ReadonlyArray<string> = [
  "packages/Common/UI",
  "packages/Common/Types",
  "packages/Common/Utils",
  "packages/App/FeatureSet/Dashboard/src",
  "packages/App/FeatureSet/AdminDashboard/src",
  "packages/App/FeatureSet/Accounts/src",
  "packages/App/FeatureSet/StatusPage/src",
  "packages/App/FeatureSet/PublicDashboard/src",
  "packages/App/FeatureSet/MobileRecorder/src",
  // The enterprise edition's front ends, when it is in the checkout.
  "ee/AdminDashboard",
  "ee/Dashboard",
];

// The writers, which decide a clock for everyone else.
const DATE_WRITERS: ReadonlyArray<string> = [
  "packages/Common/Types/Date.ts",
  "packages/Common/Types/DateLanguage.ts",
];

const SKIPPED_DIRECTORIES: ReadonlyArray<string> = [
  "node_modules",
  "Tests",
  "__tests__",
  "build",
  "dist",
  "public",
  "Locales",
];

const SOURCE_FILE: RegExp = /\.(ts|tsx)$/;
const TEST_FILE: RegExp = /\.(test|spec)\.tsx?$/;

export type ClockPin =
  | "literal"
  | "positional"
  | "intl"
  | "hour-option"
  | "pattern"
  | "browser";

export interface FoundClockPin {
  kind: ClockPin;
  line: number;
  detail: string;
}

// use12HourFormat: false, use12HourClock: true.
const LITERAL_CLOCK: RegExp =
  /\b(use12HourFormat|use12HourClock)\s*:\s*(true|false)\b/g;

// hour12: true, hourCycle: "h23".
const INTL_CLOCK: RegExp =
  /\bhour12\s*:\s*(true|false)\b|\bhourCycle\s*:\s*(["'`])h(?:11|12|23|24)\2/g;

const HOUR_OPTION_PIN: RegExp = /\bgetHourOption\(\s*(true|false)\s*\)/g;

// A long date's clock, by its place: (date, onlyShowDate, use12HourFormat, ...).
const LONG_DATE_CALL: RegExp = /\bgetDateAsLocalFormattedString\s*\(/g;
const LITERAL_BOOLEAN: RegExp = /^(true|false)$/;

// A custom pattern handed to the custom writer: format: "HH:mm".
const CUSTOM_WRITER_CALL: RegExp =
  /\bgetDateAsCustomFormattedStringInTimezone\s*\(/g;
const LITERAL_FORMAT_KEY: RegExp = /\bformat\s*:\s*(["'`])([^"'`$]*)\1/;

// A pattern that writes a clock of the day: an hour, 12- or 24-hour.
const CLOCK_IN_PATTERN: RegExp = /[Hh]/;
const MOMENT_ESCAPES: RegExp = /\[[^\]]*\]/g;

// The browser's clock read for itself.
const BROWSER_CLOCK_READ: RegExp = /\.\s*(hour12|hourCycle)\b(?!\s*=[^=])/g;

const WHITESPACE: RegExp = /\s+/g;
const QUOTES: string = "\"'`";
const OPENING: string = "([{";
const CLOSING: string = ")]}";

// A call's arguments, each as written: brackets and strings kept whole.
export const splitArguments: (text: string) => Array<string> = (
  text: string,
): Array<string> => {
  const parts: Array<string> = [];
  let depth: number = 0;
  let quote: string | null = null;
  let start: number = 0;

  for (let index: number = 0; index < text.length; index++) {
    const character: string = text[index]!;

    if (quote) {
      if (character === "\\") {
        index++;
      } else if (character === quote) {
        quote = null;
      }

      continue;
    }

    if (QUOTES.includes(character)) {
      quote = character;
    } else if (OPENING.includes(character)) {
      depth++;
    } else if (CLOSING.includes(character)) {
      depth--;
    } else if (character === "," && depth === 0) {
      parts.push(text.slice(start, index));
      start = index + 1;
    }
  }

  parts.push(text.slice(start));

  return parts
    .map((part: string): string => {
      return part.replace(/\/\/[^\n]*/g, "").trim();
    })
    .filter((part: string): boolean => {
      return part.length > 0;
    });
};

// Every clock `text` pins itself, as its file reads.
export const findClockPins: (text: string) => Array<FoundClockPin> = (
  text: string,
): Array<FoundClockPin> => {
  const found: Array<FoundClockPin> = [];

  for (const match of text.matchAll(LITERAL_CLOCK)) {
    found.push({
      kind: "literal",
      line: lineOf(text, match.index!),
      detail: match[0].replace(WHITESPACE, " "),
    });
  }

  for (const match of text.matchAll(INTL_CLOCK)) {
    found.push({
      kind: "intl",
      line: lineOf(text, match.index!),
      detail: match[0].replace(WHITESPACE, " "),
    });
  }

  for (const match of text.matchAll(HOUR_OPTION_PIN)) {
    found.push({
      kind: "hour-option",
      line: lineOf(text, match.index!),
      detail: match[0].replace(WHITESPACE, ""),
    });
  }

  for (const match of text.matchAll(LONG_DATE_CALL)) {
    const call: ReturnType<typeof readCallArguments> = readCallArguments(
      text,
      match.index! + match[0].length - 1,
    );
    const clock: string | undefined = call
      ? splitArguments(call.text)[2]
      : undefined;

    if (clock && LITERAL_BOOLEAN.test(clock)) {
      found.push({
        kind: "positional",
        line: lineOf(text, match.index!),
        detail: `getDateAsLocalFormattedString(..., ..., ${clock})`,
      });
    }
  }

  for (const match of text.matchAll(CUSTOM_WRITER_CALL)) {
    const call: ReturnType<typeof readCallArguments> = readCallArguments(
      text,
      match.index! + match[0].length - 1,
    );
    const pattern: string | undefined = call
      ? call.text.match(LITERAL_FORMAT_KEY)?.[2]
      : undefined;

    if (
      pattern !== undefined &&
      CLOCK_IN_PATTERN.test(pattern.replace(MOMENT_ESCAPES, ""))
    ) {
      found.push({
        kind: "pattern",
        line: lineOf(text, match.index!),
        detail: pattern,
      });
    }
  }

  for (const match of text.matchAll(BROWSER_CLOCK_READ)) {
    found.push({
      kind: "browser",
      line: lineOf(text, match.index!),
      detail: `.${match[1]}`,
    });
  }

  return found;
};

interface AllowedClockPin {
  file: string;
  kind: ClockPin;
  detail: string;
  reason: string;
}

export const ALLOWED_CLOCK_PINS: ReadonlyArray<AllowedClockPin> = [
  {
    file: "packages/Common/Utils/Exceptions/ExceptionInsight.ts",
    kind: "literal",
    detail: "use12HourFormat: false",
    reason:
      "An exception's evidence is written once, at detect time, in UTC, and read by every reader of the insight and by OneUptime AI: one 24-hour clock for all of them.",
  },
  {
    file: "packages/Common/Types/OnCallDutyPolicy/OnCallCalendarFeedUtil.ts",
    kind: "literal",
    detail: "use12HourFormat: false",
    reason:
      "An on-call calendar feed's descriptions, read in a calendar app beside the times the app draws on its own clock: one 24-hour shape for every line of every feed, a schedule's feed included, which no one person's clock decides.",
  },
  {
    file: "packages/Common/Utils/Dashboard/ClockWidgetFormat.ts",
    kind: "intl",
    detail: "hour12: true",
    reason:
      "The clock widget's face reads only the day period's word from it (getClockMeridiemInLocale), for a face its dashboard's editor set to 12-hour; its digits are written apart.",
  },
  {
    file: "packages/App/FeatureSet/Dashboard/src/Components/OnCallRule/WorkingHoursText.ts",
    kind: "intl",
    detail: "hour12: true",
    reason:
      "The 12-hour branch of a clock its caller chose and hands it (options.use12HourFormat): the 24-hour branch returns before it.",
  },
  {
    file: "ee/AdminDashboard/Backups/BackupFormat.ts",
    kind: "intl",
    detail: "hour12: false",
    reason:
      "isClockOnUtc compares two machine readings of the same moment, one in the backup's zone and one in UTC: it writes nothing a person reads.",
  },
  {
    file: "packages/App/FeatureSet/Dashboard/src/Utils/BreadcrumbTimelinePresentation.ts",
    kind: "pattern",
    detail: "HH:mm:ss.SSS",
    reason:
      "An exception breadcrumb's clock to the millisecond, as a log line writes it: one shape in every language and on every clock (#7912).",
  },
];

const isAllowed: (file: string, pin: FoundClockPin) => boolean = (
  file: string,
  pin: FoundClockPin,
): boolean => {
  return ALLOWED_CLOCK_PINS.some((allowed: AllowedClockPin): boolean => {
    return (
      allowed.file === file &&
      allowed.kind === pin.kind &&
      allowed.detail === pin.detail
    );
  });
};

const sourceFiles: (directory: string) => Array<string> = (
  directory: string,
): Array<string> => {
  const files: Array<string> = [];

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    const full: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      if (!SKIPPED_DIRECTORIES.includes(entry.name)) {
        files.push(...sourceFiles(full));
      }

      continue;
    }

    if (SOURCE_FILE.test(entry.name) && !TEST_FILE.test(entry.name)) {
      files.push(full);
    }
  }

  return files;
};

interface ScannedFile {
  file: string;
  text: string;
}

const readScannedFiles: () => Array<ScannedFile> = (): Array<ScannedFile> => {
  const scanned: Array<ScannedFile> = [];

  for (const directory of SCANNED_DIRECTORIES) {
    const full: string = path.join(REPOSITORY, directory);

    if (!fs.existsSync(full)) {
      continue;
    }

    for (const file of sourceFiles(full)) {
      scanned.push({
        file: path.relative(REPOSITORY, file).split(path.sep).join("/"),
        text: fs.readFileSync(file, "utf8"),
      });
    }
  }

  return scanned;
};

describe("a time is written on the reader's clock, never on one a page pins", () => {
  const scanned: Array<ScannedFile> = readScannedFiles();

  test("no front end, and no code they share, pins a time's clock itself", () => {
    const found: Array<string> = [];

    for (const source of scanned) {
      if (DATE_WRITERS.includes(source.file)) {
        continue;
      }

      for (const pin of findClockPins(source.text)) {
        if (!isAllowed(source.file, pin)) {
          found.push(`${source.file}:${pin.line} ${pin.kind} ${pin.detail}`);
        }
      }
    }

    // The sweep reads the front ends: thousands of files.
    expect(scanned.length).toBeGreaterThan(1000);
    expect(found).toEqual([]);
  });

  test("the writers are the ones that decide a clock", () => {
    const date: ScannedFile | undefined = scanned.find(
      (item: ScannedFile): boolean => {
        return item.file === "packages/Common/Types/Date.ts";
      },
    );

    expect(date).toBeDefined();
    // The reader's clock is learnt from the browser there, after their choice.
    expect(
      findClockPins(date!.text).some((pin: FoundClockPin): boolean => {
        return pin.kind === "browser";
      }),
    ).toBe(true);
    expect(date!.text).toContain("isTwelveHourClock(this.userClock)");
  });

  test("every exception is still where it is listed, with its reason", () => {
    for (const allowed of ALLOWED_CLOCK_PINS) {
      const source: ScannedFile | undefined = scanned.find(
        (item: ScannedFile): boolean => {
          return item.file === allowed.file;
        },
      );

      // ee/ is read only when it is in the checkout.
      if (!source && allowed.file.startsWith("ee/")) {
        continue;
      }

      expect(source).toBeDefined();
      expect(
        findClockPins(source!.text).some((pin: FoundClockPin): boolean => {
          return pin.kind === allowed.kind && pin.detail === allowed.detail;
        }),
      ).toBe(true);
      expect(allowed.reason.length).toBeGreaterThan(40);
    }
  });

  test.each<[string, number]>([
    // The forms #10304 found.
    [
      "OneUptimeDate.getDateAsLocalFormattedString(displayableDate, false, false, true)",
      1,
    ],
    ["OneUptimeDate.getDateAsLocalFormattedString(value, false, false);", 1],
    [
      'const NEXT_RUN_FORMAT = { hour: "2-digit", minute: "2-digit", hour12: false };',
      1,
    ],
    // A literal clock, however it is handed over.
    ["getLocalTimeString(date, { use12HourFormat: false })", 1],
    ["getTimeStringInTimezone(date, { timezone, use12HourFormat: true })", 1],
    ["{ use12HourClock: true }", 1],
    ['{ hour: "numeric", hourCycle: "h23" }', 1],
    ['{ hour: getHourOption(true), minute: "2-digit" }', 1],
    // A clock of the day in a custom pattern.
    [
      'OneUptimeDate.getDateAsCustomFormattedStringInTimezone({ date, format: "HH:mm", timezone })',
      1,
    ],
    [
      'OneUptimeDate.getDateAsCustomFormattedStringInTimezone({ date, format: "ddd D MMM h:mm A" })',
      1,
    ],
    // The browser's clock, read for itself.
    [
      'new Intl.DateTimeFormat(undefined, { hour: "numeric" }).resolvedOptions().hour12',
      1,
    ],
    ["if (resolved.hourCycle) {", 1],
    // A clock the caller was handed, or none: the writer decides.
    ["getLocalTimeString(date, { use12HourFormat })", 0],
    [
      "getLocalTimeString(date, { use12HourFormat: OneUptimeDate.getUserPrefers12HourFormat() })",
      0,
    ],
    ["{ hour: getHourOption(use12HourFormat), hour12: use12HourFormat }", 0],
    ["OneUptimeDate.getDateAsLocalFormattedString(date)", 0],
    ["OneUptimeDate.getDateAsLocalFormattedString(date, true)", 0],
    [
      "OneUptimeDate.getDateAsLocalFormattedString(date, false, use12HourFormat)",
      0,
    ],
    [
      "OneUptimeDate.getDateAsLocalFormattedString(date, false, undefined, true)",
      0,
    ],
    // A pattern with no clock, or a clock chosen by a variable.
    [
      'OneUptimeDate.getDateAsCustomFormattedStringInTimezone({ date, format: "MMMM YYYY" })',
      0,
    ],
    [
      'OneUptimeDate.getDateAsCustomFormattedStringInTimezone({ date, format: twelveHour ? "h:mm A" : "HH:mm" })',
      0,
    ],
    // Setting a clock is the writer's own work, not a read.
    ["options.hour12 = Boolean(shape.use12HourFormat);", 0],
  ])("finds %p %p time(s)", (source: string, count: number) => {
    expect(findClockPins(source)).toHaveLength(count);
  });

  test("names the kind, the line and the clock it finds", () => {
    expect(
      findClockPins(
        [
          "const a = 1;",
          "const time = OneUptimeDate.getLocalTimeString(at, {",
          "  use12HourFormat: false,",
          "});",
        ].join("\n"),
      ),
    ).toEqual([{ kind: "literal", line: 3, detail: "use12HourFormat: false" }]);
  });

  test("an exception is one file's, for one clock", () => {
    expect(
      isAllowed("packages/Common/Utils/Exceptions/ExceptionInsight.ts", {
        kind: "literal",
        line: 1,
        detail: "use12HourFormat: false",
      }),
    ).toBe(true);
    expect(
      isAllowed("packages/Common/UI/Components/Other.tsx", {
        kind: "literal",
        line: 1,
        detail: "use12HourFormat: false",
      }),
    ).toBe(false);
    expect(
      isAllowed("packages/Common/Utils/Exceptions/ExceptionInsight.ts", {
        kind: "literal",
        line: 1,
        detail: "use12HourFormat: true",
      }),
    ).toBe(false);
  });

  /*
   * writeMomentInTimezone pinned 24-hour for every reader, an exception of
   * its own; it takes its reader's clock now, 24-hour when none is named
   * (#11595), and pins none.
   */
  test("the moment a person's message writes in their zone pins no clock", () => {
    const source: string = fs.readFileSync(
      path.join(REPOSITORY, "packages/Common/Utils/MomentPhrases.ts"),
      "utf8",
    );

    expect(findClockPins(source)).toEqual([]);
    expect(
      ALLOWED_CLOCK_PINS.some((allowed: AllowedClockPin): boolean => {
        return allowed.file === "packages/Common/Utils/MomentPhrases.ts";
      }),
    ).toBe(false);
  });

  test("an argument holding a comma, a call or a string is one argument", () => {
    expect(
      splitArguments('a, fn(b, c), "d, e", { f: 1, g: 2 }, [h, i] // note'),
    ).toEqual(["a", "fn(b, c)", '"d, e"', "{ f: 1, g: 2 }", "[h, i]"]);
  });
});
