// UX rule: Docs/ux/README.md#errors
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import germanLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/de.json";
import {
  getOnCallLogStepWords,
  getOnCallRunWords,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ExecutionLogs/OnCallLogLineWords";
import {
  OnCallLogLineCode,
  readOnCallLogLine,
} from "../../../Types/OnCallDutyPolicy/OnCallLogLine";
import { OnCallPageChannel } from "../../../Types/OnCallDutyPolicy/OnCallPageChannel";
import { OnCallPolicyRunRecordKind } from "../../../Types/OnCallDutyPolicy/OnCallPolicyRunLine";
import UserNotificationEventType from "../../../Types/UserNotification/UserNotificationEventType";
import {
  createTranslator,
  Translator,
} from "../../../UI/Utils/TranslateTemplate";
import { getEnglishLeft } from "../../Helpers/EnglishLeft";

/*
 * THE LINES OF THE ON-CALL LOGS, AS THE RUST SERVER WRITES THEM, READ BY THE
 * DASHBOARD.
 *
 * rust/crates/ou-domain-incidents/tests/fixtures/on_call_log_lines.json has
 * every line the server writes into the status message of an on-call run, of
 * a step of it and of a person's page: "runs" and "steps" about a record, and
 * "testRuns" and "testSteps" of a test page. What it writes of a page's
 * "notifications" is asked about in RustMessageLines.test.ts.
 * ou-domain-incidents' own test holds the file to the lines it writes. The
 * Dashboard reads each of them back and says it in the reader's language.
 */

type Lines = {
  runs: Array<string>;
  testRuns: Array<string>;
  steps: Array<string>;
  testSteps: Array<string>;
};

const LINES: Lines = JSON.parse(
  fs.readFileSync(
    path.resolve(
      __dirname,
      "../../../../..",
      "rust/crates/ou-domain-incidents/tests/fixtures/on_call_log_lines.json",
    ),
    "utf8",
  ),
);

const GERMAN: Translator = createTranslator((text: string) => {
  return (germanLocale as unknown as Record<string, string>)[text];
}, "de");

const REAL_PAGE: UserNotificationEventType =
  UserNotificationEventType.IncidentCreated;
const TEST_PAGE: UserNotificationEventType = UserNotificationEventType.TestPage;

function runWords(
  statusMessage: string,
  userNotificationEventType: UserNotificationEventType,
): string | null {
  return getOnCallRunWords(GERMAN, {
    statusMessage,
    userNotificationEventType,
  });
}

function stepWords(
  statusMessage: string,
  userNotificationEventType: UserNotificationEventType,
): string | null {
  return getOnCallLogStepWords(GERMAN, {
    statusMessage,
    userNotificationEventType,
    userName: "Ada Lovelace",
    teamName: "Payments",
    scheduleName: "Primary",
  });
}

// Names people gave, which every reader gets as they are.
const QUOTED: Array<string> = [
  "Ada Lovelace (ada@example.com)",
  "Page the shop",
];

// Said in German, and whole: none of the line's English is left in it.
function expectWhole(line: string, words: string | null): void {
  expect(words).toEqual(expect.any(String));
  expect(words).not.toBe(line);
  expect(getEnglishLeft({ line, words: words || "", quoted: QUOTED })).toEqual(
    [],
  );
}

describe("a line of an on-call log is said in the reader's language", () => {
  test.each(LINES.runs)("a run: %s", (line: string) => {
    expectWhole(line, runWords(line, REAL_PAGE));
  });

  test.each(LINES.testRuns)("a test page's run: %s", (line: string) => {
    expectWhole(line, runWords(line, TEST_PAGE));
  });

  test.each(LINES.steps)("a step, or a person's page: %s", (line: string) => {
    expectWhole(line, stepWords(line, REAL_PAGE));
  });

  test.each(LINES.testSteps)("a person's test page: %s", (line: string) => {
    expectWhole(line, stepWords(line, TEST_PAGE));
  });
});

describe("a run, or a person's page, whose last try failed", () => {
  const OUT_OF_TRIES: string =
    "OneUptime tried 10 times in 36 minutes to move this run on, and every try failed, so it stopped paging. The last try failed with: ";

  test("on the database says so in the reader's words", () => {
    expect(
      runWords(
        `${OUT_OF_TRIES}the database could not be read or written.`,
        REAL_PAGE,
      ),
    ).toContain(
      "OneUptime konnte seine Datenbank nicht lesen oder beschreiben.",
    );
  });

  test("on anything else quotes what the server wrote", () => {
    expect(
      runWords(
        `${OUT_OF_TRIES}This policy has no rule of that name.`,
        REAL_PAGE,
      ),
    ).toMatch(/mit: This policy has no rule of that name\.$/);
  });
});

describe("a run whose record needed nobody before it paged anybody", () => {
  test.each(Object.values(OnCallPolicyRunRecordKind))(
    "about an %s",
    (recordKind: OnCallPolicyRunRecordKind) => {
      const line: string = `Execution completed without paging because ${recordKind} is acknowledged or resolved.`;

      expect(readOnCallLogLine(line)).toEqual({
        code: OnCallLogLineCode.RunEndedWhileWaiting,
        recordKind,
      });
    },
  );

  test("says that nobody was paged", () => {
    const line: string =
      "Execution completed without paging because alert is acknowledged or resolved.";

    expect(
      getOnCallRunWords(
        createTranslator((text: string) => {
          return text;
        }, "en"),
        { statusMessage: line },
      ),
    ).toBe(
      "Execution completed because the alert was acknowledged or resolved. Nobody was paged.",
    );
  });
});

describe("a page answered once its record was somebody else's", () => {
  const line: string = "Page answered by Ada Lovelace (ada@example.com).";

  test("names who answered, on the run and on the person's line", () => {
    expect(readOnCallLogLine(line)).toEqual({
      code: OnCallLogLineCode.PageAnsweredBy,
      name: "Ada Lovelace (ada@example.com)",
    });

    for (const words of [runWords, stepWords]) {
      expect(words(line, REAL_PAGE)).toBe(
        "Ada Lovelace (ada@example.com) hat die Alarmierung beantwortet.",
      );
    }
  });

  test("a line that names nobody is drawn as written", () => {
    expect(readOnCallLogLine("Page answered by .")).toBeNull();
  });
});

describe("a test page somebody acknowledged", () => {
  test.each([
    [
      "Test page acknowledged by Ada Lovelace (ada@example.com) by SMS after 14 seconds.",
      { channel: OnCallPageChannel.SMS, seconds: 14 },
    ],
    [
      "Test page acknowledged by Ada Lovelace (ada@example.com) by phone call after 1 second.",
      { channel: OnCallPageChannel.Call, seconds: 1 },
    ],
    [
      "Test page acknowledged by Ada Lovelace (ada@example.com) by push notification after 3 minutes.",
      { channel: OnCallPageChannel.Push, seconds: 180 },
    ],
    ["Test page acknowledged by Ada Lovelace (ada@example.com).", {}],
  ])("%s", (line: string, from: Record<string, unknown>) => {
    expect(readOnCallLogLine(line)).toEqual({
      code: OnCallLogLineCode.TestPageAcknowledged,
      name: "Ada Lovelace (ada@example.com)",
      ...from,
    });
  });

  test("is worded on a test page's row only", () => {
    const line: string =
      "Test page acknowledged by Ada Lovelace (ada@example.com) by SMS after 14 seconds.";

    expect(runWords(line, TEST_PAGE)).toBe(
      GERMAN.translateTemplate(
        "{{name}} acknowledged it by SMS after {{time}}.",
        {
          name: "Ada Lovelace (ada@example.com)",
          time: GERMAN.translatePlural(
            { one: "{{count}} second", other: "{{count}} seconds" },
            14,
          ),
        },
      ),
    );
    expect(runWords(line, REAL_PAGE)).toBeNull();
  });

  // Not the server's own words: a time that no line says so.
  test("is read only as the server writes it", () => {
    expect(
      readOnCallLogLine(
        "Test page acknowledged by Ada by SMS after 1 minutes.",
      ),
    ).toBeNull();
  });
});
