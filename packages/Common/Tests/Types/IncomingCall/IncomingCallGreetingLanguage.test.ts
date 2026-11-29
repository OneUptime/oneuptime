import {
  CALL_LANGUAGE_VOICES,
  CALL_VOICES,
  CALL_VOICE_READER_LANGUAGES,
  CallVoice,
  SPOKEN_CALL_VOICES,
  SpokenCallVoice,
} from "../../../Types/Call/CallVoice";
import {
  INCOMING_CALL_GREETING_LANGUAGES,
  IncomingCallGreetingSpeech,
  getIncomingCallGreetingLanguage,
  getIncomingCallGreetingLanguageError,
  getIncomingCallGreetingSpeech,
  toStoredIncomingCallGreetingLanguage,
} from "../../../Types/IncomingCall/IncomingCallGreetingLanguage";
import { DEFAULT_READER_LANGUAGE } from "../../../Types/ReaderLanguage";
import { describe, expect, test } from "@jest/globals";

/*
 * THE LANGUAGE AN INCOMING CALL POLICY'S GREETINGS ARE IN, AND THE VOICE
 * THAT SPEAKS THEM (#11549).
 *
 * English, or one of the languages a call can be spoken in; a German
 * policy's greetings are spoken by German's voice of the kind the Twilio
 * account chose. Every policy that says none, and every call through an
 * account that keeps its default voice, is spoken in English as before.
 */

const OTHER_LANGUAGES: Array<string> = INCOMING_CALL_GREETING_LANGUAGES.filter(
  (language: string): boolean => {
    return language !== DEFAULT_READER_LANGUAGE;
  },
);

describe("the languages a policy's greetings can be in", () => {
  test("English first, then every language a call can be spoken in, each once", () => {
    expect(INCOMING_CALL_GREETING_LANGUAGES[0]).toBe("en");
    expect(OTHER_LANGUAGES).toEqual([...CALL_VOICE_READER_LANGUAGES]);
    expect(new Set(INCOMING_CALL_GREETING_LANGUAGES).size).toBe(
      INCOMING_CALL_GREETING_LANGUAGES.length,
    );
    expect(INCOMING_CALL_GREETING_LANGUAGES).toHaveLength(17);
  });

  test("never Persian: no provider has a voice for it", () => {
    expect(INCOMING_CALL_GREETING_LANGUAGES).not.toContain("fa");
  });

  test("each has a woman's and a man's voice", () => {
    for (const language of OTHER_LANGUAGES) {
      expect(
        CALL_LANGUAGE_VOICES.filter((voice: SpokenCallVoice): boolean => {
          return voice.readerLanguage === language;
        }),
      ).toHaveLength(2);
    }
  });
});

describe("a stored language", () => {
  test.each([...INCOMING_CALL_GREETING_LANGUAGES])(
    "%s is itself, the spaces around it let go",
    (language: string) => {
      expect(getIncomingCallGreetingLanguage(language)).toBe(language);
      expect(getIncomingCallGreetingLanguage(`  ${language} `)).toBe(language);
    },
  );

  test("none, or any other value, is English: a stored value never stops a call", () => {
    for (const value of [
      undefined,
      null,
      "",
      "   ",
      "fa",
      "DE",
      "de-DE",
      "deutsch",
      "zh",
      42,
      {},
      ["de"],
    ]) {
      expect(getIncomingCallGreetingLanguage(value)).toBe("en");
    }
  });
});

describe("a written language", () => {
  test("one of the list, or none, is taken", () => {
    for (const value of [
      undefined,
      null,
      "",
      "  ",
      ...INCOMING_CALL_GREETING_LANGUAGES,
      " de ",
    ]) {
      expect(getIncomingCallGreetingLanguageError(value)).toBeNull();
    }
  });

  test("anything else is refused, naming what may be written", () => {
    for (const value of ["fa", "DE", "de-DE", "Deutsch", "xx", 7, true]) {
      const error: string | null = getIncomingCallGreetingLanguageError(value);

      expect(error).toContain(`"${String(value)}"`);
      expect(error).toContain(INCOMING_CALL_GREETING_LANGUAGES.join(", "));
      expect(error).toContain("leave it empty for English");
    }
  });

  test("a refused value is cut in what it repeats", () => {
    const error: string | null = getIncomingCallGreetingLanguageError(
      "x".repeat(500),
    );

    expect(error).toContain(`"${"x".repeat(100)}"`);
    expect(error).not.toContain("x".repeat(101));
  });

  test("is stored as the list writes it, and an empty one as none", () => {
    expect(toStoredIncomingCallGreetingLanguage(" de ")).toBe("de");
    expect(toStoredIncomingCallGreetingLanguage("zh-TW")).toBe("zh-TW");
    expect(toStoredIncomingCallGreetingLanguage("en")).toBe("en");
    expect(toStoredIncomingCallGreetingLanguage("")).toBeNull();
    expect(toStoredIncomingCallGreetingLanguage("   ")).toBeNull();
    expect(toStoredIncomingCallGreetingLanguage(null)).toBeNull();
  });
});

describe("how a policy's greetings are spoken", () => {
  test.each([...CALL_VOICES])(
    "through an account speaking as %s: each language's voice of its kind, in its language",
    (chosen: CallVoice) => {
      for (const language of OTHER_LANGUAGES) {
        const speech: IncomingCallGreetingSpeech =
          getIncomingCallGreetingSpeech({
            accountVoice: chosen.value,
            greetingLanguage: language,
          });

        expect(speech.language).toBe(language);
        expect(speech.voice!.readerLanguage).toBe(language);
        // A woman's for a woman's, a man's for a man's: each language has both.
        expect(speech.voice!.gender).toBe(chosen.gender);
        expect(SPOKEN_CALL_VOICES).toContain(speech.voice);
      }
    },
  );

  test("the maker's own voice where it has one of that kind: Polly for Polly, Google for Google", () => {
    expect(
      getIncomingCallGreetingSpeech({
        accountVoice: "Polly.Joanna-Neural",
        greetingLanguage: "de",
      }).voice!.value,
    ).toBe("Polly.Vicki-Neural");
    expect(
      getIncomingCallGreetingSpeech({
        accountVoice: "Polly.Matthew-Neural",
        greetingLanguage: "de",
      }).voice!.value,
    ).toBe("Polly.Daniel-Neural");
    expect(
      getIncomingCallGreetingSpeech({
        accountVoice: "Google.en-US-Neural2-J",
        greetingLanguage: "ru",
      }).voice!.value,
    ).toBe("Google.ru-RU-Wavenet-B");
    // Japanese has no Google woman's voice: Polly's is the one of that kind.
    expect(
      getIncomingCallGreetingSpeech({
        accountVoice: "Google.en-US-Neural2-F",
        greetingLanguage: "ja",
      }).voice!.value,
    ).toBe("Polly.Kazuha-Neural");
  });

  test("in English, the account's own voice says them, as before", () => {
    for (const chosen of CALL_VOICES) {
      for (const greetingLanguage of [undefined, null, "", "en"]) {
        expect(
          getIncomingCallGreetingSpeech({
            accountVoice: chosen.value,
            greetingLanguage: greetingLanguage,
          }),
        ).toEqual({ voice: chosen, language: "en" });
      }
    }
  });

  test("through an account that keeps its default voice, in English, by its default voice, whatever the language", () => {
    for (const accountVoice of [undefined, null, "", "man", "alice"]) {
      for (const greetingLanguage of INCOMING_CALL_GREETING_LANGUAGES) {
        expect(
          getIncomingCallGreetingSpeech({
            accountVoice: accountVoice,
            greetingLanguage: greetingLanguage,
          }),
        ).toEqual({ voice: null, language: "en" });
      }
    }
  });

  test("a language no call is spoken in is English, in the account's voice", () => {
    for (const greetingLanguage of ["fa", "xx", "DE"]) {
      expect(
        getIncomingCallGreetingSpeech({
          accountVoice: "Polly.Amy-Neural",
          greetingLanguage: greetingLanguage,
        }),
      ).toEqual({
        voice: CALL_VOICES.find((voice: CallVoice): boolean => {
          return voice.value === "Polly.Amy-Neural";
        }),
        language: "en",
      });
    }
  });

  test("one language's words never go to another language's voice", () => {
    for (const chosen of [null, ...CALL_VOICES]) {
      for (const greetingLanguage of INCOMING_CALL_GREETING_LANGUAGES) {
        const speech: IncomingCallGreetingSpeech =
          getIncomingCallGreetingSpeech({
            accountVoice: chosen?.value,
            greetingLanguage: greetingLanguage,
          });

        if (speech.voice) {
          expect(speech.voice.readerLanguage).toBe(speech.language);
        } else {
          expect(speech.language).toBe("en");
        }
      }
    }
  });
});
