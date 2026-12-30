// UX rule: Docs/ux/README.md#errors
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import germanLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/de.json";
import persianLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/fa.json";
import {
  getMessageLineWords,
  NO_ANSWER_REASONS,
  NOT_SENT_AGAIN_REASONS,
  PROJECT_BLOCKED_IN_OLDER_ROWS,
  SERVER_LINES,
  ServerLine,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationLogs/MessageLineWords";
import { getOnCallLogNotificationLineWords } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ExecutionLogs/OnCallLogLineWords";
import { readRefusalValues } from "../../../Types/Exception/RefusalWithValues";
import { OnCallPageChannel } from "../../../Types/OnCallDutyPolicy/OnCallPageChannel";
import {
  POP_DIRECTIONAL_ISOLATE,
  RIGHT_TO_LEFT_ISOLATE,
} from "../../../Types/ReadingDirection";
import {
  createTranslator,
  Translator,
} from "../../../UI/Utils/TranslateTemplate";
import { getEnglishLeft } from "../../Helpers/EnglishLeft";

/*
 * WHAT THE RUST SERVER WRITES ABOUT A MESSAGE, READ BY THE DASHBOARD (#22215).
 *
 * rust/crates/ou-notifications/tests/fixtures/message_lines.json has the
 * lines the server writes into the log of an SMS, a call or another message,
 * and into the notification of the page it was sent for: "worded" is said in
 * the reader's language, "asWritten" are some of those there are no words
 * for. The crate's own test holds the file to what the server writes, and
 * this one the Dashboard to the file: a line that changes on either side
 * fails one of the two.
 */

interface MessageLines {
  worded: Array<string>;
  asWritten: Array<string>;
}

function readFixture<T>(crateName: string, fileName: string): T {
  return JSON.parse(
    fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../../rust/crates",
        crateName,
        "tests/fixtures",
        fileName,
      ),
      "utf8",
    ),
  );
}

const LINES: MessageLines = readFixture(
  "ou-notifications",
  "message_lines.json",
);

const ON_CALL_LINES: Record<string, Array<string>> = readFixture(
  "ou-domain-incidents",
  "on_call_log_lines.json",
);

const ALL_NOTIFICATIONS: Array<string> = [
  ...LINES.worded,
  ...(ON_CALL_LINES["notifications"] || []),
];

const ALL_LINES: Array<string> = [
  ...LINES.worded,
  ...Object.values(ON_CALL_LINES).flat(),
];

const GERMAN: Translator = createTranslator((text: string) => {
  return (germanLocale as unknown as Record<string, string>)[text];
}, "de");

const PERSIAN: Translator = createTranslator((text: string) => {
  return (persianLocale as unknown as Record<string, string>)[text];
}, "fa");

const ENGLISH: Translator = createTranslator((text: string) => {
  return text;
}, "en");

function wordsOf(translator: Translator, statusMessage: string): string | null {
  return getOnCallLogNotificationLineWords(translator, {
    statusMessage,
    channel: OnCallPageChannel.SMS,
  });
}

// What a line quotes: an address, what a provider answered.
const QUOTED: Array<string> = [
  "ada@example.com",
  "Invalid 'to' address",
  "Service temporarily unavailable",
  // A permission's name, which is English on every page.
  "Create Call and SMS",
];

describe("a line about a message is said in the reader's language", () => {
  test.each(ALL_NOTIFICATIONS)("%s", (line: string) => {
    const words: string | null = wordsOf(GERMAN, line);

    expect(wordsOf(ENGLISH, line)).toEqual(expect.any(String));
    expect(words).toEqual(expect.any(String));
    expect(words).not.toBe(line);
    expect(words).not.toBe(wordsOf(ENGLISH, line));
    // Whole: none of the line's English is left in it.
    expect(
      getEnglishLeft({ line, words: words || "", quoted: QUOTED }),
    ).toEqual([]);
  });

  // Whole: never half of it in the reader's words.
  test.each(LINES.asWritten)("shown as written: %s", (line: string) => {
    expect(wordsOf(GERMAN, line)).toBeNull();
  });
});

describe("the Dashboard knows no line that the server does not write", () => {
  test.each(
    SERVER_LINES.map(({ line }: ServerLine): string => {
      return line;
    }).filter((line: string): boolean => {
      return line !== PROJECT_BLOCKED_IN_OLDER_ROWS;
    }),
  )("%s", (template: string) => {
    const isWritten: boolean = ALL_LINES.some((line: string): boolean => {
      return (
        line === template ||
        readRefusalValues({ template, terms: [] }, line) !== null
      );
    });

    expect(isWritten).toBe(true);
  });

  test.each([...NO_ANSWER_REASONS.keys(), ...NOT_SENT_AGAIN_REASONS.keys()])(
    "a reason: %s",
    (reason: string) => {
      const isGiven: boolean = ALL_LINES.some((line: string): boolean => {
        return (
          line.includes(`(${reason})`) || line.includes(`because ${reason}.`)
        );
      });

      expect(isGiven).toBe(true);
    },
  );
});

describe("what a reader gets for a line", () => {
  test.each([
    // The database's own error stays in the server's log.
    [
      "Not sent yet. OneUptime tries again until the page is answered. Last try: OneUptime could not read its database.",
      "Not sent yet. OneUptime tries again until the page is answered. The last try failed with: OneUptime could not read its database.",
    ],
    [
      "Not sent, and not tried again because the page was answered. Last try: Twilio: request failed (its host name was not found).",
      "This was not sent. Execution completed because this page was acknowledged. The last try failed with: Twilio could not be reached. Its host name was not found.",
    ],
    [
      "Telegram could not be reached: it did not answer in time (tried 2 times). The message may have been sent all the same.",
      "Telegram could not be reached. It did not answer in time. The message may have been sent all the same. OneUptime tried 2 times.",
    ],
    [
      "WhatsApp returned HTTP 503 (tried 3 times): Service temporarily unavailable",
      "WhatsApp returned HTTP 503. OneUptime tried 3 times. Provider error: Service temporarily unavailable",
    ],
    // That it could not be reached says it all.
    [
      "Twilio: request failed (it could not be connected to).",
      "Twilio could not be reached.",
    ],
    [
      "OneUptime stopped while this was on its way, so it may not have arrived. It is not sent again because the incident episode is resolved.",
      "OneUptime stopped while this was on its way, so it may not have arrived. Execution completed because the incident episode was resolved.",
    ],
    [
      PROJECT_BLOCKED_IN_OLDER_ROWS,
      "This project has been blocked. Please contact your administrator.",
    ],
  ])("%s", (line: string, words: string) => {
    expect(getMessageLineWords(ENGLISH, line)).toBe(words);
  });

  test("the reason of a last try reads from the right in Persian", () => {
    const reason: string = PERSIAN.translateTemplate(
      "OneUptime could not read its database.",
    );

    expect(reason).toMatch(/^OneUptime /);
    expect(
      getMessageLineWords(
        PERSIAN,
        "Not sent yet. OneUptime tries again until the page is answered. Last try: OneUptime could not read its database.",
      ),
    ).toContain(`${RIGHT_TO_LEFT_ISOLATE}${reason}${POP_DIRECTIONAL_ISOLATE}`);
  });

  test("a last try that has no words is quoted as it was written", () => {
    expect(
      getMessageLineWords(
        ENGLISH,
        "Not sent yet. OneUptime tries again until the page is answered. Last try: The 'To' number +1555 is not a valid phone number.",
      ),
    ).toBe(
      "Not sent yet. OneUptime tries again until the page is answered. The last try failed with: The 'To' number +1555 is not a valid phone number.",
    );
  });

  test.each([
    // A reason of tomorrow's server: none of the line is in the reader's words.
    "Twilio: request failed (the moon was in the way).",
    "Not sent, and not tried again because of the moon. Last try: Placing call...",
    "It is not known whether this arrived. It is not sent again because the moon is full. Last try: Placing call...",
    // Somebody else's sentence, which only looks like one of the server's.
    "Sorry. The number could not be reached: the connection was refused.",
    "The gateway returned HTTP 503.",
    "Twilio returned HTTP 5030.",
    "SMS sent.",
    "",
  ])("shown as written: %s", (line: string) => {
    expect(getMessageLineWords(GERMAN, line)).toBeNull();
  });
});
