import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { getOnCallLogOwnLineSentence } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ExecutionLogs/OnCallLogLineWords";
import { readOnCallLogLine } from "../../../Types/OnCallDutyPolicy/OnCallLogLine";
import {
  CALL_VOICEMAIL_MESSAGE,
  getCallAwaitingOutcomeMessage,
  getCallOutcomeMessage,
} from "../../../Types/OnCallDutyPolicy/OnCallSentLine";
import {
  createTranslator,
  Translator,
} from "../../../UI/Utils/TranslateTemplate";

/*
 * WHAT A PAGE'S PHONE CALL SAYS, IN EVERY LANGUAGE OF THE DASHBOARD
 * (#11525, #17198): that it is ringing, whichever provider placed it, and
 * that voicemail took it, where nobody says whether a message was left.
 */

type Locale = Record<string, string>;

const LOCALES_DIRECTORY: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Locales",
);

const LANGUAGES: Array<string> = fs
  .readdirSync(LOCALES_DIRECTORY)
  .filter((file: string): boolean => {
    return file.endsWith(".json");
  })
  .map((file: string): string => {
    return path.basename(file, ".json");
  });

// As the server names who placed a call (provider_words.rs).
const PROVIDERS: Array<string> = [
  "Twilio",
  "Telnyx",
  "Vonage",
  "Plivo",
  "Azure Communication Services",
  "Sinch",
  "SIP Voice Gateway",
  "The SMS and call gateway",
];

const CALL_ID: string = "5f1c7a52-6a4e-4a37-9f0e-6a8d1f2b3c4d";

function readLocale(language: string): Locale {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIRECTORY, `${language}.json`), "utf8"),
  ) as Locale;
}

function wordsOf(locale: Locale, language: string, line: string): string {
  const translator: Translator = createTranslator((text: string) => {
    return locale[text];
  }, language);

  return (
    getOnCallLogOwnLineSentence(translator, {
      line: readOnCallLogLine(line),
      isTestPage: false,
    }) || ""
  );
}

describe("a page's phone call, in the reader's words", () => {
  test("the Dashboard's languages are read", () => {
    expect(LANGUAGES).toHaveLength(18);
  });

  test.each(LANGUAGES)("%s", (language: string) => {
    const locale: Locale = readLocale(language);

    for (const provider of PROVIDERS) {
      const ringing: string = wordsOf(
        locale,
        language,
        getCallAwaitingOutcomeMessage(CALL_ID, provider),
      );

      expect(ringing).toContain(CALL_ID);
      expect(ringing).not.toContain(provider);
      expect(ringing.includes("will say how it ended")).toBe(language === "en");
    }

    const voicemail: string = wordsOf(locale, language, CALL_VOICEMAIL_MESSAGE);

    // French sets a space that does not break before a colon.
    expect(voicemail.replace(/\s/g, " ")).toBe(locale[CALL_VOICEMAIL_MESSAGE]);
    expect(voicemail === CALL_VOICEMAIL_MESSAGE).toBe(language === "en");
    expect(
      wordsOf(
        locale,
        language,
        getCallOutcomeMessage({
          callId: CALL_ID,
          sentence: CALL_VOICEMAIL_MESSAGE,
        }),
      ),
    ).toContain(voicemail);
  });
});
