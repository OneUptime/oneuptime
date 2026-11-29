import {
  CALL_VOICE_READER_LANGUAGES,
  CallVoice,
  SpokenCallVoice,
  getCallVoice,
  getCallVoiceForLanguage,
} from "../Call/CallVoice";
import { DEFAULT_READER_LANGUAGE } from "../ReaderLanguage";

/*
 * THE LANGUAGE AN INCOMING CALL POLICY'S GREETINGS ARE WRITTEN IN (#11549).
 *
 * A policy's greetings - its Greeting, No Answer and No One Available
 * messages (IncomingCallPolicy) - are words a team writes itself, in
 * whatever language it works in. They were always spoken by the voice of
 * the Twilio account the call came in on, which speaks English: a German
 * greeting was read with English pronunciation, and was hard to follow.
 *
 * A policy says which language its greetings are in
 * (IncomingCallPolicy.greetingLanguage): English, or one of the languages a
 * call can be spoken in (CALL_VOICE_READER_LANGUAGES, which Persian is not -
 * no provider has a Persian voice). The call then speaks them with that
 * language's voice of the kind the account chose (getCallVoiceForLanguage):
 * a woman's for a woman's, a man's for a man's, of the same maker where
 * there is one. OneUptime's own words in the call - "Connecting you to the
 * next available engineer.", a message left empty, the line that is off -
 * are said in that language too, so one voice never reads another
 * language's words (IncomingCallMessages).
 *
 * KEPT AS IT WAS for every policy there is: one that says no language - every
 * policy made before this, and one made through the API without it - is
 * English, and so is a call through an account that keeps its default
 * voice, which speaks English only. Such a call is spoken exactly as before:
 * in "alice", or the account's chosen voice, in English.
 *
 * Pure, with no Node or browser APIs: the server, the Notification service
 * and the Dashboard read the same list.
 */

// The languages a policy's greetings can be in: English, then the others, in the voices' order.
export const INCOMING_CALL_GREETING_LANGUAGES: ReadonlyArray<string> =
  Object.freeze([DEFAULT_READER_LANGUAGE, ...CALL_VOICE_READER_LANGUAGES]);

/*
 * The language a value names, as the list writes it, the spaces around it
 * let go - or English for none: null, empty, or any other value (a later
 * release's, a typo kept by an older one). So a stored value never stops a
 * call from being spoken: at worst it is English, as every call was.
 */
export function getIncomingCallGreetingLanguage(value: unknown): string {
  if (typeof value !== "string") {
    return DEFAULT_READER_LANGUAGE;
  }

  const language: string = value.trim();

  return INCOMING_CALL_GREETING_LANGUAGES.includes(language)
    ? language
    : DEFAULT_READER_LANGUAGE;
}

/*
 * Why a write's language is refused, or null when it is taken: one of the
 * list, or none - left out, null or empty - for English. A value the list
 * does not hold is refused rather than kept as English, so a typo through
 * the API or Terraform says so.
 */
export function getIncomingCallGreetingLanguageError(
  value: unknown,
): string | null {
  if (value === undefined || value === null) {
    return null;
  }

  if (typeof value === "string" && value.trim() === "") {
    return null;
  }

  if (
    typeof value === "string" &&
    INCOMING_CALL_GREETING_LANGUAGES.includes(value.trim())
  ) {
    return null;
  }

  return `The greeting language "${String(value).slice(0, 100)}" is not one an incoming call can be spoken in. Choose one of ${INCOMING_CALL_GREETING_LANGUAGES.join(", ")}, or leave it empty for English.`;
}

/*
 * What a write stores for a language it gives: the language as the list
 * writes it, or null for an empty one - English. A value
 * getIncomingCallGreetingLanguageError refuses never gets here.
 */
export function toStoredIncomingCallGreetingLanguage(
  value: unknown,
): string | null {
  if (typeof value !== "string" || value.trim() === "") {
    return null;
  }

  return getIncomingCallGreetingLanguage(value);
}

// How a policy's greetings are spoken: by which voice, in which language.
export interface IncomingCallGreetingSpeech {
  /*
   * The voice that says them, one of OneUptime's: the greetings' language's
   * voice, or the account's own. None for an account that keeps its default
   * voice: the greetings are then said in "alice", as they always were.
   */
  voice: SpokenCallVoice | null;
  /*
   * The language they are spoken in, as OneUptime names it: the greetings'
   * own when a voice of it says them, else English. OneUptime's own words
   * in the call are written in it.
   */
  language: string;
}

/*
 * How a policy whose greetings are in `greetingLanguage` is spoken on a call
 * through an account that chose `accountVoice` (#11549):
 *
 *   - its language's voice of the kind the account chose, when the language
 *     is not English and has one (getCallVoiceForLanguage), in its language;
 *   - else the account's own voice - or none, its default - in English, as
 *     every call to a policy was spoken.
 */
export function getIncomingCallGreetingSpeech(data: {
  accountVoice: unknown;
  greetingLanguage: unknown;
}): IncomingCallGreetingSpeech {
  const chosen: CallVoice | null = getCallVoice(data.accountVoice);
  const language: string = getIncomingCallGreetingLanguage(
    data.greetingLanguage,
  );

  if (language !== DEFAULT_READER_LANGUAGE) {
    const voice: SpokenCallVoice | null = getCallVoiceForLanguage(
      chosen,
      language,
    );

    if (voice && voice.readerLanguage === language) {
      return { voice: voice, language: language };
    }
  }

  return { voice: chosen, language: DEFAULT_READER_LANGUAGE };
}
