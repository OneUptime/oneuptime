import ProductBrandingText from "../../../../Server/Utils/ProductBrandingText";
import {
  FIRST_STRONG_ISOLATE,
  POP_DIRECTIONAL_ISOLATE,
  SERVER_LOCALES,
  getCodeTextTranslator,
  getServerTranslator,
} from "../../../../Server/Utils/ServerTranslation";
import { ProductBranding } from "../../../../Types/Branding/ProductBranding";
import { DEFAULT_READER_LANGUAGE } from "../../../../Types/ReaderLanguage";
import { createTranslator, Translator } from "../../../../Types/Translator";
import {
  GSM_7_SINGLE_SEGMENT_LENGTH,
  SmsEncoding,
  SmsSegmentCount,
  UCS_2_SINGLE_SEGMENT_LENGTH,
  countSmsSegments,
} from "../../../../Utils/Sms/SmsSegments";
import {
  INCOMING_CALL_VERIFICATION_CODE_SMS,
  VERIFICATION_CODE_SMS,
  VERIFICATION_CODE_SMS_TEMPLATES,
  VerificationCodeSmsKind,
  getVerificationCodeSms,
} from "../../../../Utils/Sms/VerificationCodeSms";
import { describe, expect, test } from "@jest/globals";

/*
 * THE TEXT THAT VERIFIES A PHONE NUMBER, IN EVERY LANGUAGE (#11548).
 *
 * The call that verifies a number speaks the person's language since #11461;
 * the text was English whatever it was. It is written in their language now
 * - both of them: the code of a number they are paged on, and of the number
 * an incoming call policy rings them on - and in English byte for byte as
 * every release sent it. Its code stays unmistakable, and it goes out in one
 * part of an SMS in every language, counted as Twilio counts it: 160
 * characters of GSM-7 for a language written in Latin letters, 70 of UCS-2
 * for one written in another script.
 */

const CODE: string = "482915";

const LANGUAGES: Array<string> = Object.keys(SERVER_LOCALES).filter(
  (language: string): boolean => {
    return language !== DEFAULT_READER_LANGUAGE;
  },
);

// The languages written in Latin letters: their texts go out in GSM-7.
const LATIN_LETTER_LANGUAGES: Array<string> = [
  "de",
  "fr",
  "es",
  "it",
  "pt",
  "nl",
  "da",
  "no",
  "sv",
];

// The languages written in another script: their texts go out in UCS-2.
const OTHER_SCRIPT_LANGUAGES: Array<string> = [
  "ru",
  "ja",
  "ko",
  "zh-CN",
  "zh-TW",
  "hi",
  "fa",
  "ar",
];

const KINDS: Array<VerificationCodeSmsKind> = [
  VerificationCodeSmsKind.NotificationMethod,
  VerificationCodeSmsKind.IncomingCallRouting,
];

// What every release sent, as UserSmsService and UserIncomingCallNumberService wrote it.
const LEGACY_TEXTS: Record<VerificationCodeSmsKind, (code: string) => string> =
  {
    [VerificationCodeSmsKind.NotificationMethod]: (code: string): string => {
      return (
        "This message is from OneUptime. Your verification code is " + code
      );
    },
    [VerificationCodeSmsKind.IncomingCallRouting]: (code: string): string => {
      return (
        "This message is from OneUptime. Your verification code for incoming call routing is " +
        code
      );
    },
  };

// An invisible formatting character: an isolate, a mark of direction, a joiner.
const FORMAT_CHARACTER: RegExp = /\p{Cf}/u;
const ZERO_WIDTH_NON_JOINER: string = "‌";

// A digit of any script: the only ones a text holds are the code's.
const ANY_DIGIT: RegExp = /\p{Nd}/gu;

function textIn(
  language: string,
  kind: VerificationCodeSmsKind,
  code: string = CODE,
): string {
  return getVerificationCodeSms({
    code: code,
    kind: kind,
    translator: getCodeTextTranslator(language),
  });
}

/*
 * The text as the Notification service hands it to Twilio for an
 * installation that goes by its own name (ProductBrandingText).
 */
function brandedAs(text: string, name: string): string {
  const branding: ProductBranding = { productName: name } as ProductBranding;

  return ProductBrandingText.brandText(text, branding);
}

describe("in English", () => {
  test.each(KINDS)(
    "%s is the text every release sent, byte for byte",
    (kind: VerificationCodeSmsKind) => {
      const legacy: string = LEGACY_TEXTS[kind](CODE);

      expect(getVerificationCodeSms({ code: CODE, kind: kind })).toBe(legacy);
      expect(
        getVerificationCodeSms({
          code: CODE,
          kind: kind,
          translator: getCodeTextTranslator(DEFAULT_READER_LANGUAGE),
        }),
      ).toBe(legacy);
      // A person whose language is English in another region.
      expect(textIn("en-GB", kind)).toBe(legacy);
    },
  );

  test("the number a person is paged on is the kind sent when none is named", () => {
    expect(getVerificationCodeSms({ code: CODE })).toBe(
      LEGACY_TEXTS[VerificationCodeSmsKind.NotificationMethod](CODE),
    );
  });

  test.each(KINDS)(
    "%s is English for a language OneUptime does not write in",
    (kind: VerificationCodeSmsKind) => {
      for (const language of ["tlh", "xx", "", "not a language"]) {
        expect(textIn(language, kind)).toBe(LEGACY_TEXTS[kind](CODE));
      }
    },
  );

  test.each(KINDS)(
    "%s is English, values and all, for a language that has not worded it",
    (kind: VerificationCodeSmsKind) => {
      // German, before its wording of the text existed.
      const withoutWording: Translator = createTranslator(
        (text: string): string | undefined => {
          return Object.values(VERIFICATION_CODE_SMS_TEMPLATES).includes(text)
            ? undefined
            : SERVER_LOCALES["de"]![text];
        },
        "de",
      );

      expect(
        getVerificationCodeSms({
          code: CODE,
          kind: kind,
          translator: withoutWording,
        }),
      ).toBe(LEGACY_TEXTS[kind](CODE));
    },
  );

  test("the English keys are the English texts, with their values", () => {
    expect(SERVER_LOCALES["en"]![VERIFICATION_CODE_SMS]).toBe(
      VERIFICATION_CODE_SMS,
    );
    expect(SERVER_LOCALES["en"]![INCOMING_CALL_VERIFICATION_CODE_SMS]).toBe(
      INCOMING_CALL_VERIFICATION_CODE_SMS,
    );
    expect(
      VERIFICATION_CODE_SMS.split("{{product}}")
        .join("OneUptime")
        .split("{{code}}"),
    ).toEqual([
      LEGACY_TEXTS[VerificationCodeSmsKind.NotificationMethod](""),
      "",
    ]);
    expect(
      INCOMING_CALL_VERIFICATION_CODE_SMS.split("{{product}}")
        .join("OneUptime")
        .split("{{code}}"),
    ).toEqual([
      LEGACY_TEXTS[VerificationCodeSmsKind.IncomingCallRouting](""),
      "",
    ]);
  });
});

describe("in every other language", () => {
  test("the scripts are told apart, and every language is in one of them", () => {
    expect(
      [...LATIN_LETTER_LANGUAGES, ...OTHER_SCRIPT_LANGUAGES].sort(),
    ).toEqual([...LANGUAGES].sort());
    expect(LANGUAGES).toHaveLength(17);
  });

  test.each(LANGUAGES)(
    "%s words both texts, and names who sends them",
    (language: string) => {
      for (const kind of KINDS) {
        const template: string = VERIFICATION_CODE_SMS_TEMPLATES[kind];
        const wording: string | undefined = SERVER_LOCALES[language]![template];

        expect(wording).toBeDefined();
        expect(wording).not.toBe(template);
        // Who sends it and the code, each once.
        expect(wording!.split("{{product}}")).toHaveLength(2);
        expect(wording!.split("{{code}}")).toHaveLength(2);

        const text: string = textIn(language, kind);

        expect(text).not.toBe(LEGACY_TEXTS[kind](CODE));
        expect(text).toContain("OneUptime");
      }
    },
  );

  test.each(LANGUAGES)(
    "%s keeps its code unmistakable: its digits alone, set apart, at the end",
    (language: string) => {
      for (const kind of KINDS) {
        const text: string = textIn(language, kind);

        // The code, once, as its digits: no other digit, of any script.
        expect(text.split(CODE)).toHaveLength(2);
        expect(text.match(ANY_DIGIT)!.join("")).toBe(CODE);

        // Nothing after it: it ends the text, as it does in English.
        expect(text.endsWith(CODE)).toBe(true);

        // A space or a colon before it, never a letter.
        const before: string = text.charAt(text.length - CODE.length - 1);

        expect([" ", ":", "："]).toContain(before);
      }
    },
  );

  test.each(LANGUAGES)(
    "%s carries no invisible character a copied code would take with it",
    (language: string) => {
      for (const kind of KINDS) {
        const text: string = textIn(language, kind);

        expect(text).not.toContain(FIRST_STRONG_ISOLATE);
        expect(text).not.toContain(POP_DIRECTIONAL_ISOLATE);

        /*
         * Persian writes a joiner inside a word (تماس‌های); nothing else of
         * the kind, anywhere.
         */
        expect(
          FORMAT_CHARACTER.test(text.split(ZERO_WIDTH_NON_JOINER).join("")),
        ).toBe(false);
      }
    },
  );

  test.each(LANGUAGES)(
    "%s keeps a code's leading zeros, and writes no number of its own",
    (language: string) => {
      for (const kind of KINDS) {
        for (const code of ["004829", "000000", "100000"]) {
          const text: string = textIn(language, kind, code);

          expect(text.endsWith(code)).toBe(true);
          expect(text.match(ANY_DIGIT)!.join("")).toBe(code);
        }
      }
    },
  );
});

describe("in one part of an SMS, as Twilio counts and bills it", () => {
  test.each(LATIN_LETTER_LANGUAGES)(
    "%s goes out in GSM-7, in one part of 160 characters",
    (language: string) => {
      for (const kind of KINDS) {
        const sent: SmsSegmentCount = countSmsSegments(textIn(language, kind));

        expect(sent.encoding).toBe(SmsEncoding.Gsm7);
        expect(sent.length).toBeLessThanOrEqual(GSM_7_SINGLE_SEGMENT_LENGTH);
        expect(sent.segments).toBe(1);
      }
    },
  );

  test.each(OTHER_SCRIPT_LANGUAGES)(
    "%s goes out in UCS-2, in one part of 70 characters",
    (language: string) => {
      for (const kind of KINDS) {
        const sent: SmsSegmentCount = countSmsSegments(textIn(language, kind));

        expect(sent.encoding).toBe(SmsEncoding.Ucs2);
        expect(sent.length).toBeLessThanOrEqual(UCS_2_SINGLE_SEGMENT_LENGTH);
        expect(sent.segments).toBe(1);
      }
    },
  );

  test.each(KINDS)(
    "%s in English goes out in GSM-7, in one part",
    (kind: VerificationCodeSmsKind) => {
      const sent: SmsSegmentCount = countSmsSegments(LEGACY_TEXTS[kind](CODE));

      expect(sent.encoding).toBe(SmsEncoding.Gsm7);
      expect(sent.segments).toBe(1);
    },
  );

  /*
   * An installation that goes by a name of its own sends it in place of
   * OneUptime, on the whole text: a name a little longer still leaves every
   * language in one part.
   */
  test.each([...LANGUAGES, DEFAULT_READER_LANGUAGE])(
    "%s still takes one part for an installation named Acme Uptime",
    (language: string) => {
      for (const kind of KINDS) {
        const sent: SmsSegmentCount = countSmsSegments(
          brandedAs(textIn(language, kind), "Acme Uptime"),
        );

        expect(sent.segments).toBe(1);
      }
    },
  );

  test("a language in Latin letters loses only the marks GSM-7 has no letter for", () => {
    // Spanish and Portuguese write "código" as "codigo", and keep "é".
    expect(textIn("es", VerificationCodeSmsKind.NotificationMethod)).toBe(
      "Este mensaje es de OneUptime. Su codigo de verificacion es " + CODE,
    );
    expect(textIn("pt", VerificationCodeSmsKind.NotificationMethod)).toBe(
      "Esta mensagem é do OneUptime. Seu codigo de verificacao é " + CODE,
    );
    // French and German keep every letter: GSM-7 has é and ä.
    expect(textIn("fr", VerificationCodeSmsKind.NotificationMethod)).toBe(
      "Ce message provient de OneUptime. Votre code de vérification est " +
        CODE,
    );
    expect(textIn("de", VerificationCodeSmsKind.NotificationMethod)).toBe(
      "Diese Nachricht ist von OneUptime. Ihr Bestätigungscode lautet " + CODE,
    );
  });

  test("a language in another script keeps every character as written", () => {
    expect(textIn("ja", VerificationCodeSmsKind.NotificationMethod)).toBe(
      "OneUptime からのメッセージです。確認コード：" + CODE,
    );
    expect(textIn("ru", VerificationCodeSmsKind.IncomingCallRouting)).toBe(
      "Сообщение от OneUptime. Код подтверждения входящих вызовов: " + CODE,
    );
    expect(textIn("fa", VerificationCodeSmsKind.NotificationMethod)).toBe(
      "این پیام از OneUptime است. کد تأیید شما: " + CODE,
    );
  });
});

describe("why the text is worded by the code text translator", () => {
  /*
   * The translator a text to a person is otherwise worded with sets every
   * value of a sentence read from the right between two invisible marks:
   * a code copied from such a text would carry them, and not be the code.
   */
  test("a sentence read from the right would set its code between isolate marks", () => {
    for (const language of ["fa", "ar"]) {
      const isolating: string = getServerTranslator(language).translateTemplate(
        VERIFICATION_CODE_SMS,
        { product: "OneUptime", code: CODE },
      );

      expect(isolating).toContain(
        `${FIRST_STRONG_ISOLATE}${CODE}${POP_DIRECTIONAL_ISOLATE}`,
      );
      expect(textIn(language, VerificationCodeSmsKind.NotificationMethod)).toBe(
        isolating
          .split(FIRST_STRONG_ISOLATE)
          .join("")
          .split(POP_DIRECTIONAL_ISOLATE)
          .join(""),
      );
    }
  });

  test("it words what the person's own translator words", () => {
    for (const language of LANGUAGES) {
      expect(getCodeTextTranslator(language).language).toBe(language);
      expect(
        getCodeTextTranslator(language).hasTranslation(VERIFICATION_CODE_SMS),
      ).toBe(true);
    }

    expect(getCodeTextTranslator("de-AT").language).toBe("de");
    expect(getCodeTextTranslator(undefined).language).toBe(
      DEFAULT_READER_LANGUAGE,
    );
  });
});
