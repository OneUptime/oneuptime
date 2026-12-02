import { ONEUPTIME_PRODUCT_NAME } from "../../Types/Branding/ProductBranding";
import { DEFAULT_READER_LANGUAGE } from "../../Types/ReaderLanguage";
import { translationKey, Translator } from "../../Types/Translator";
import { writeSmsMessage } from "./Gsm7Text";

/*
 * THE TEXT MESSAGE THAT VERIFIES A PERSON'S PHONE NUMBER, IN THEIR LANGUAGE
 * (#11548).
 *
 * Adding a phone number texts it a code, which the person types back: the
 * number they get pages on (Server/Services/UserSmsService), and the number
 * an incoming call policy rings them on (UserIncomingCallNumberService). The
 * call that verifies a number is said in the language the person reads
 * OneUptime in (#11461, Utils/Call/VerificationCodeCall); the text was
 * English whatever it was. It is written in their language now, from the
 * server's locales: who sends it, then the code.
 *
 * In English it is what it always was, byte for byte - for a person who
 * reads English, and for one whose language OneUptime does not write in.
 *
 * THE CODE IS UNMISTAKABLE in every language: it goes in as its digits
 * alone, as they were drawn (a leading zero kept), never grouped or written
 * in a script's own digits, with a space or a colon before it and nothing
 * but the end of the text, a space or a full stop after it. It is never set
 * between the invisible marks a language read from the right sets a value
 * apart with (getCodeTextTranslator, Server/Utils/ServerTranslation): a
 * code copied from the text carries them, and is then not the code.
 *
 * IN ONE PART OF AN SMS in every language (SmsSegments): written in GSM-7's
 * characters wherever they have a look-alike when the language is written
 * in Latin letters - Spanish's "codigo de verificacion", as a page's text
 * writes it (OnCallPageSms) - and, in another script, kept as written, in
 * UCS-2, whose part holds 70 characters (Gsm7Text's writeSmsMessage).
 * Tests/Utils/Sms/VerificationCodeSms holds every language to it.
 *
 * Pure, with no Node, browser or database APIs.
 */

/*
 * The text that verifies a number OneUptime pages: who sends it, then the
 * code. The product is OneUptime: the Notification service puts the name an
 * installation goes by in its place (ProductBrandingText), on the whole text.
 */
export const VERIFICATION_CODE_SMS: string = translationKey(
  "This message is from {{product}}. Your verification code is {{code}}",
);

// The text that verifies the number an incoming call policy rings a person on.
export const INCOMING_CALL_VERIFICATION_CODE_SMS: string = translationKey(
  "This message is from {{product}}. Your verification code for incoming call routing is {{code}}",
);

// The two texts, by what the number is for.
export enum VerificationCodeSmsKind {
  // A number for SMS and calls that page the person.
  NotificationMethod = "NotificationMethod",
  // The number an incoming call policy rings the person on.
  IncomingCallRouting = "IncomingCallRouting",
}

export const VERIFICATION_CODE_SMS_TEMPLATES: Readonly<
  Record<VerificationCodeSmsKind, string>
> = {
  [VerificationCodeSmsKind.NotificationMethod]: VERIFICATION_CODE_SMS,
  [VerificationCodeSmsKind.IncomingCallRouting]:
    INCOMING_CALL_VERIFICATION_CODE_SMS,
};

/*
 * The English text, byte for byte as every release has sent it: no full
 * stop after the code.
 */
const getEnglishVerificationCodeSms: (
  kind: VerificationCodeSmsKind,
  code: string,
) => string = (kind: VerificationCodeSmsKind, code: string): string => {
  if (kind === VerificationCodeSmsKind.IncomingCallRouting) {
    return (
      `This message is from ${ONEUPTIME_PRODUCT_NAME}. Your verification code for incoming call routing is ` +
      code
    );
  }

  return (
    `This message is from ${ONEUPTIME_PRODUCT_NAME}. Your verification code is ` +
    code
  );
};

/*
 * The text that verifies a number, with its code: in English without a
 * translator, or with one of English or of a language that has not worded
 * it; else in the translator's language (getCodeTextTranslator), written as
 * it goes out (writeSmsMessage).
 */
export const getVerificationCodeSms: (data: {
  code: string;
  kind?: VerificationCodeSmsKind | undefined;
  translator?: Translator | undefined;
}) => string = (data: {
  code: string;
  kind?: VerificationCodeSmsKind | undefined;
  translator?: Translator | undefined;
}): string => {
  const kind: VerificationCodeSmsKind =
    data.kind || VerificationCodeSmsKind.NotificationMethod;
  const template: string = VERIFICATION_CODE_SMS_TEMPLATES[kind];
  const translator: Translator | undefined = data.translator;

  if (
    !translator ||
    translator.language === DEFAULT_READER_LANGUAGE ||
    !translator.hasTranslation(template)
  ) {
    return getEnglishVerificationCodeSms(kind, data.code);
  }

  return writeSmsMessage(
    translator.translateTemplate(template, {
      product: ONEUPTIME_PRODUCT_NAME,
      code: data.code,
    }),
  );
};
