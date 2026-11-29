// UX rule: Docs/ux/README.md#numbers-dates-and-plurals
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { lineOf, readCallArguments } from "../Helpers/CallScan";

/*
 * A TIME WRITTEN IN A PERSON'S ZONE IS WRITTEN ON THEIR CLOCK (#10304).
 *
 * A person chooses a 12- or 24-hour clock in User Settings
 * (User.clockFormat), beside their time zone. The server writes their times
 * away from any browser - an owner's incident email, an on-call shift's,
 * a missed call's, a security email's "When" - and wrote every one of them
 * on a 12-hour clock: OneUptimeDate's server-side default. Each of those
 * writes already names the person's zone, from the record it read with it;
 * one that names the zone and not the clock wrote a German's 24-hour
 * choice as "5:14 PM".
 *
 * So on the server, a time writer handed a person's own zone - a user's,
 * an owner's, a recipient's, an account's: `user.timezone`,
 * `recipient.timezone`, `userTimezone` - is handed their clock too:
 * `use12HourFormat: OneUptimeDate.getPrefers12HourFormatFor(user)`, or for
 * the request rows of a security email (RequestOriginUtil.getEmailVars)
 * `clockFormat: user.clockFormat`. A day with no time (onlyShowDate: true)
 * has no clock. And the read that gives the zone selects the clock: the
 * owners' reads, and UserService.getTimeReaderForUser for a person by id.
 *
 * Today's exceptions are listed below, each with its reason, and the list
 * only shrinks: an exception that is no longer in its file fails too.
 */

const REPOSITORY: string = path.resolve(__dirname, "..", "..", "..", "..");

// The server, its workers, and the enterprise edition's when checked out.
const SCANNED_DIRECTORIES: ReadonlyArray<string> = [
  "packages/Common/Server",
  "packages/App/FeatureSet/Workers",
  "packages/App/FeatureSet/Identity",
  "packages/App/FeatureSet/Notification",
  "packages/App/FeatureSet/BaseAPI",
  "ee/Server",
];

const SKIPPED_DIRECTORIES: ReadonlyArray<string> = [
  "node_modules",
  "Tests",
  "__tests__",
  "build",
  "dist",
];

const SOURCE_FILE: RegExp = /\.(ts|tsx)$/;
const TEST_FILE: RegExp = /\.(test|spec)\.tsx?$/;

// The writers of a time in a zone a caller names.
const ZONE_WRITER_CALL: RegExp =
  /\b(OneUptimeDate\.(?:getDateAsFormattedHTMLInMultipleTimezones|getDateAsFormattedStringInMultipleTimezones|getDateAsFormattedArrayInMultipleTimezones|getDateAsFormattedStringInTimezone|getTimeStringInTimezone)|RequestOriginUtil\.getEmailVars)\s*\(/g;

/*
 * A person's own zone, read off the record that names them: user.timezone,
 * recipient?.timezone, alreadySavedUser.timezone, data.user.timezone,
 * userTimezone.
 */
const PERSONS_ZONE: RegExp =
  /\b(?:user|users|owner|recipient|account|alreadySavedUser|member|holder|person|caller|reader|viewer)\??\.timezone\b|\buserTimezone\b/;

const NAMES_THE_CLOCK: RegExp = /\buse12HourFormat\s*:|\bclockFormat\s*:/;

const DAY_WITHOUT_A_TIME: RegExp = /\bonlyShowDate\s*:\s*true\b/;

export interface FoundZoneWithoutClock {
  writer: string;
  line: number;
}

// Every write of a time in a person's zone that does not name their clock.
export const findZonesWithoutClock: (
  text: string,
) => Array<FoundZoneWithoutClock> = (
  text: string,
): Array<FoundZoneWithoutClock> => {
  const found: Array<FoundZoneWithoutClock> = [];

  for (const match of text.matchAll(ZONE_WRITER_CALL)) {
    const call: ReturnType<typeof readCallArguments> = readCallArguments(
      text,
      match.index! + match[0].length - 1,
    );

    if (!call) {
      continue;
    }

    if (
      PERSONS_ZONE.test(call.text) &&
      !NAMES_THE_CLOCK.test(call.text) &&
      !DAY_WITHOUT_A_TIME.test(call.text)
    ) {
      found.push({ writer: match[1]!, line: lineOf(text, match.index!) });
    }
  }

  return found;
};

interface AllowedZoneWithoutClock {
  file: string;
  writer: string;
  reason: string;
}

export const ALLOWED_ZONES_WITHOUT_CLOCK: ReadonlyArray<AllowedZoneWithoutClock> =
  [];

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

describe("a time written in a person's zone is written on their clock", () => {
  const scanned: Array<ScannedFile> = readScannedFiles();

  test("no server write names a person's zone without their clock", () => {
    const found: Array<string> = [];

    for (const source of scanned) {
      for (const write of findZonesWithoutClock(source.text)) {
        const isAllowed: boolean = ALLOWED_ZONES_WITHOUT_CLOCK.some(
          (allowed: AllowedZoneWithoutClock): boolean => {
            return (
              allowed.file === source.file && allowed.writer === write.writer
            );
          },
        );

        if (!isAllowed) {
          found.push(`${source.file}:${write.line} ${write.writer}`);
        }
      }
    }

    // The sweep reads the server: thousands of files.
    expect(scanned.length).toBeGreaterThan(1000);
    expect(found).toEqual([]);
  });

  test("the sweep reads the writes #10304 put on the person's clock", () => {
    const expected: Array<[string, RegExp]> = [
      // An owner's incident email.
      [
        "packages/App/FeatureSet/Workers/Jobs/IncidentOwners/SendCreatedResourceNotification.ts",
        /use12HourFormat: OneUptimeDate\.getPrefers12HourFormatFor\(user\)/,
      ],
      // An on-call shift's email.
      [
        "packages/Common/Server/Services/OnCallDutyPolicyScheduleService.ts",
        /getTimeReaderForUser\(sendEmailToUserId\)/,
      ],
      // A security email's "When".
      [
        "packages/Common/Server/Utils/RequestOrigin/RequestOriginUtil.ts",
        /use12HourFormat: OneUptimeDate\.getPrefers12HourFormatFor\(data\)/,
      ],
    ];

    for (const [file, pattern] of expected) {
      const source: ScannedFile | undefined = scanned.find(
        (item: ScannedFile): boolean => {
          return item.file === file;
        },
      );

      expect(source).toBeDefined();
      expect(source!.text).toMatch(pattern);
    }
  });

  test("every exception is still where it is listed, with its reason", () => {
    for (const allowed of ALLOWED_ZONES_WITHOUT_CLOCK) {
      const source: ScannedFile | undefined = scanned.find(
        (item: ScannedFile): boolean => {
          return item.file === allowed.file;
        },
      );

      expect(source).toBeDefined();
      expect(
        findZonesWithoutClock(source!.text).some(
          (write: FoundZoneWithoutClock): boolean => {
            return write.writer === allowed.writer;
          },
        ),
      ).toBe(true);
      expect(allowed.reason.length).toBeGreaterThan(40);
    }
  });

  test.each<[string, number]>([
    // The forms #10304 found: the zone, and not the clock.
    [
      "OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({ date: declaredAt, timezones: user.timezone ? [user.timezone] : [] })",
      1,
    ],
    [
      "OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({\n  date: facts.deadline,\n  timezones: recipient.timezone ? [recipient.timezone] : [],\n})",
      1,
    ],
    [
      "OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({ date: rosterStartAt, timezones: userTimezone ? [userTimezone] : [Timezone.GMT] })",
      1,
    ],
    [
      "RequestOriginUtil.getEmailVars({ origin: origin, timezone: alreadySavedUser.timezone })",
      1,
    ],
    [
      "OneUptimeDate.getDateAsFormattedStringInTimezone({ date: at, timezone: user.timezone || DEFAULT_EMAIL_TIMEZONE })",
      1,
    ],
    // The person's clock, beside their zone.
    [
      "OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({ date, timezones: user.timezone ? [user.timezone] : [], use12HourFormat: OneUptimeDate.getPrefers12HourFormatFor(user) })",
      0,
    ],
    [
      "RequestOriginUtil.getEmailVars({ origin, timezone: data.user.timezone, clockFormat: data.user.clockFormat })",
      0,
    ],
    // A day has no clock.
    [
      "OneUptimeDate.getDateAsFormattedStringInTimezone({ date, timezone: reader.timezone, onlyShowDate: true })",
      0,
    ],
    // No person's zone: a status page's subscribers, a schedule's lines.
    [
      "OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({ date, timezones: statuspage.subscriberTimezones || [], use12HourFormat: true })",
      0,
    ],
    [
      "OneUptimeDate.getDateAsFormattedStringInMultipleTimezones({ date, timezones: [timezone] })",
      0,
    ],
  ])("finds %p %p time(s)", (source: string, count: number) => {
    expect(findZonesWithoutClock(source)).toHaveLength(count);
  });

  test("names the writer and the line", () => {
    expect(
      findZonesWithoutClock(
        [
          "const a = 1;",
          "const b = OneUptimeDate.getDateAsFormattedStringInTimezone({",
          "  date: at,",
          "  timezone: user.timezone,",
          "});",
        ].join("\n"),
      ),
    ).toEqual([
      { writer: "OneUptimeDate.getDateAsFormattedStringInTimezone", line: 2 },
    ]);
  });
});
