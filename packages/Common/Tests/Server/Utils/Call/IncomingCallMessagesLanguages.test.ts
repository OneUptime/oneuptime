import IncomingCallPolicy from "../../../../Models/DatabaseModels/IncomingCallPolicy";
import {
  SERVER_LOCALES,
  getCallTranslator,
} from "../../../../Server/Utils/ServerTranslation";
import { INCOMING_CALL_GREETING_LANGUAGES } from "../../../../Types/IncomingCall/IncomingCallGreetingLanguage";
import {
  DEFAULT_INCOMING_CALL_GREETING_MESSAGE,
  DEFAULT_INCOMING_CALL_NO_ANSWER_MESSAGE,
  DEFAULT_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE,
  INCOMING_CALL_NEXT_ENGINEER_MESSAGE,
  INCOMING_CALL_POLICY_OFF_MESSAGE,
  ONEUPTIME_INCOMING_CALL_MESSAGES,
  STORED_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE,
  getIncomingCallMessageWords,
  isOneUptimeIncomingCallMessage,
} from "../../../../Types/IncomingCall/IncomingCallMessages";
import { DEFAULT_READER_LANGUAGE } from "../../../../Types/ReaderLanguage";
import { Translator } from "../../../../Types/Translator";
import { describe, expect, test } from "@jest/globals";
import { getMetadataArgsStorage } from "typeorm";
import { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";

/*
 * AN INCOMING CALL POLICY'S MESSAGES, IN THE LANGUAGE ITS CALL IS SPOKEN IN
 * (#11549).
 *
 * The team's own words go out as written, in whatever language they wrote
 * them; OneUptime's - the line before each next person is rung, the line of
 * a policy that is off, an emptied message's default and the messages a new
 * policy is stored with - are worded in the call's language, so a German
 * voice never reads English words. In English every message reads exactly
 * as it always has.
 */

const LANGUAGES: Array<string> = Object.keys(SERVER_LOCALES).filter(
  (language: string): boolean => {
    return language !== DEFAULT_READER_LANGUAGE;
  },
);

// The columns' defaults: what every new policy is stored with.
function columnDefaultOf(propertyName: string): unknown {
  return getMetadataArgsStorage()
    .filterColumns(IncomingCallPolicy)
    .find((column: ColumnMetadataArgs): boolean => {
      return column.propertyName === propertyName;
    })?.options.default;
}

describe("OneUptime's own words", () => {
  test("are every message a policy holds or says that its team did not write", () => {
    expect(ONEUPTIME_INCOMING_CALL_MESSAGES).toEqual([
      DEFAULT_INCOMING_CALL_GREETING_MESSAGE,
      DEFAULT_INCOMING_CALL_NO_ANSWER_MESSAGE,
      DEFAULT_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE,
      STORED_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE,
      INCOMING_CALL_POLICY_OFF_MESSAGE,
      INCOMING_CALL_NEXT_ENGINEER_MESSAGE,
    ]);
  });

  test("are what a new policy is stored with, word for word", () => {
    for (const column of [
      "greetingMessage",
      "noAnswerMessage",
      "noOneAvailableMessage",
    ]) {
      const stored: unknown = columnDefaultOf(column);

      expect(typeof stored).toBe("string");
      expect(isOneUptimeIncomingCallMessage(stored as string)).toBe(true);
    }

    expect(columnDefaultOf("greetingMessage")).toBe(
      DEFAULT_INCOMING_CALL_GREETING_MESSAGE,
    );
    expect(columnDefaultOf("noAnswerMessage")).toBe(
      DEFAULT_INCOMING_CALL_NO_ANSWER_MESSAGE,
    );
    expect(columnDefaultOf("noOneAvailableMessage")).toBe(
      STORED_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE,
    );
    // A policy says none until its team says one: English, as before.
    expect(columnDefaultOf("greetingLanguage")).toBeUndefined();
  });

  test.each(LANGUAGES)("%s words every one", (language: string) => {
    for (const message of ONEUPTIME_INCOMING_CALL_MESSAGES) {
      const wording: string | undefined = SERVER_LOCALES[language]![message];

      expect({ message, wording }).toEqual({
        message,
        wording: expect.any(String),
      });
      expect(wording).not.toBe(message);
      expect(wording!.trim()).toBe(wording);
    }
  });

  test("the English is itself", () => {
    for (const message of ONEUPTIME_INCOMING_CALL_MESSAGES) {
      expect(SERVER_LOCALES["en"]![message]).toBe(message);
    }
  });

  test("a message is OneUptime's only as written, the spaces around it let go", () => {
    expect(
      isOneUptimeIncomingCallMessage(
        `  ${DEFAULT_INCOMING_CALL_GREETING_MESSAGE}  `,
      ),
    ).toBe(true);

    for (const message of [
      "",
      " ",
      null,
      undefined,
      "Please wait while we connect you to the on-call engineer",
      "please wait while we connect you to the on-call engineer.",
      "Bitte warten Sie, während wir Sie mit dem Bereitschaftsingenieur verbinden.",
      "Welcome to Acme support.",
    ]) {
      expect(isOneUptimeIncomingCallMessage(message)).toBe(false);
    }
  });
});

describe("what a caller hears for one of the policy's messages", () => {
  const german: Translator = getCallTranslator("de");
  const english: Translator = getCallTranslator("en");

  test("the team's own words, as written, in any language the call is spoken in", () => {
    for (const translator of [german, english, getCallTranslator("ja")]) {
      for (const message of [
        "Willkommen beim Acme-Bereitschaftsdienst.",
        "Welcome to Acme support.",
        "  Spaces kept as stored.  ",
      ]) {
        expect(
          getIncomingCallMessageWords({
            message: message,
            defaultMessage: DEFAULT_INCOMING_CALL_GREETING_MESSAGE,
            translator: translator,
          }),
        ).toBe(message);
      }
    }
  });

  test("a message of only spaces is said as stored, as every call said it", () => {
    expect(
      getIncomingCallMessageWords({
        message: "   ",
        defaultMessage: DEFAULT_INCOMING_CALL_GREETING_MESSAGE,
        translator: german,
      }),
    ).toBe("   ");
  });

  test("an emptied one is OneUptime's default, in the call's language", () => {
    for (const message of [null, undefined, ""]) {
      expect(
        getIncomingCallMessageWords({
          message: message,
          defaultMessage: DEFAULT_INCOMING_CALL_NO_ANSWER_MESSAGE,
          translator: german,
        }),
      ).toBe("Niemand ist erreichbar. Bitte versuchen Sie es später erneut.");
    }
  });

  test("one kept as a new policy is stored with is OneUptime's, in the call's language", () => {
    expect(
      getIncomingCallMessageWords({
        message: STORED_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE,
        defaultMessage: DEFAULT_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE,
        translator: german,
      }),
    ).toBe(
      SERVER_LOCALES["de"]![STORED_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE],
    );
  });

  test("in English, every message reads exactly as it always has", () => {
    for (const message of ONEUPTIME_INCOMING_CALL_MESSAGES) {
      expect(
        getIncomingCallMessageWords({
          message: message,
          defaultMessage: DEFAULT_INCOMING_CALL_GREETING_MESSAGE,
          translator: english,
        }),
      ).toBe(message);
      expect(
        getIncomingCallMessageWords({
          message: undefined,
          defaultMessage: message,
          translator: english,
        }),
      ).toBe(message);
    }
  });

  test.each(
    INCOMING_CALL_GREETING_LANGUAGES.filter((language: string): boolean => {
      return language !== DEFAULT_READER_LANGUAGE;
    }),
  )(
    "in %s, every one of OneUptime's is the language's own wording",
    (language: string) => {
      const translator: Translator = getCallTranslator(language);

      for (const message of ONEUPTIME_INCOMING_CALL_MESSAGES) {
        expect(
          getIncomingCallMessageWords({
            message: undefined,
            defaultMessage: message,
            translator: translator,
          }),
        ).toBe(SERVER_LOCALES[language]![message]);
      }
    },
  );
});
