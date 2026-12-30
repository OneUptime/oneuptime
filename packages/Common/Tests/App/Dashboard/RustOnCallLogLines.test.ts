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

/*
 * THE LINES OF THE ON-CALL LOGS, AS THE RUST SERVER WRITES THEM, READ BY THE
 * DASHBOARD.
 *
 * rust/crates/ou-domain-incidents/tests/fixtures/on_call_log_lines.json has
 * every line the server writes into the status message of an on-call run, of
 * a step of it and of a person's page: "runs" and "steps" about a record,
 * "testRuns" and "testSteps" of a test page, and "own", what only this server
 * tells. ou-domain-incidents' own test holds the file to the lines it writes.
 * The Dashboard reads each of the others back and says it in the reader's
 * language.
 */

type Lines = {
  runs: Array<string>;
  testRuns: Array<string>;
  steps: Array<string>;
  testSteps: Array<string>;
  own: Array<string>;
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

describe("a line of an on-call log is said in the reader's language", () => {
  test.each(LINES.runs)("a run: %s", (line: string) => {
    expect(runWords(line, REAL_PAGE)).toEqual(expect.any(String));
    expect(runWords(line, REAL_PAGE)).not.toBe(line);
  });

  test.each(LINES.testRuns)("a test page's run: %s", (line: string) => {
    expect(runWords(line, TEST_PAGE)).toEqual(expect.any(String));
    expect(runWords(line, TEST_PAGE)).not.toBe(line);
  });

  test.each(LINES.steps)("a step, or a person's page: %s", (line: string) => {
    expect(stepWords(line, REAL_PAGE)).toEqual(expect.any(String));
    expect(stepWords(line, REAL_PAGE)).not.toBe(line);
  });

  test.each(LINES.testSteps)("a person's test page: %s", (line: string) => {
    expect(stepWords(line, TEST_PAGE)).toEqual(expect.any(String));
    expect(stepWords(line, TEST_PAGE)).not.toBe(line);
  });

  // A line that gets words of its own belongs in one of the other lists.
  test.each(LINES.own)("drawn as written: %s", (line: string) => {
    expect(runWords(line, REAL_PAGE)).toBeNull();
    expect(stepWords(line, REAL_PAGE)).toBeNull();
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
