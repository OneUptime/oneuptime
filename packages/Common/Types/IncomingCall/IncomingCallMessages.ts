import { translationKey, Translator } from "../Translator";

/*
 * What a caller hears from an incoming call policy when it has no message of
 * its own for the moment: the call handler (Notification/API/IncomingCall)
 * reads these out, and the policy's Settings page shows them in place of a
 * message that was emptied, so it says what callers really hear.
 *
 * A new policy is stored with messages of its own (the columns' defaults,
 * IncomingCallPolicy): these are read only for one whose message was cleared.
 *
 * They are OneUptime's own words, so they are said in the language the
 * policy's greetings are spoken in (#11549, IncomingCallGreetingLanguage):
 * English as they always were, or, for a policy whose greetings are in
 * another language with a voice of it, worded in that language from the
 * server's locales (getCallTranslator) - and so is a message a policy keeps
 * as a column's default wrote it, word for word: it is OneUptime's too
 * (getIncomingCallMessageWords).
 */

// Before the first person is rung.
export const DEFAULT_INCOMING_CALL_GREETING_MESSAGE: string = translationKey(
  "Please wait while we connect you to the on-call engineer.",
);

// When every rule rang and nobody answered.
export const DEFAULT_INCOMING_CALL_NO_ANSWER_MESSAGE: string = translationKey(
  "No one is available. Please try again later.",
);

// When no rule has anybody to ring.
export const DEFAULT_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE: string =
  translationKey(
    "We're sorry, but no on-call engineer is currently available.",
  );

/*
 * What a new policy is stored with as its No One Available Message: the
 * column's default (IncomingCallPolicy), longer than the one said for an
 * emptied message.
 */
export const STORED_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE: string =
  translationKey(
    "We are sorry, but no on-call engineer is currently available. Please try again later or contact support.",
  );

// When the policy does not answer calls (it is turned off).
export const INCOMING_CALL_POLICY_OFF_MESSAGE: string = translationKey(
  "Sorry, this service is currently disabled.",
);

// Before each next person is rung, once the one before did not answer.
export const INCOMING_CALL_NEXT_ENGINEER_MESSAGE: string = translationKey(
  "Connecting you to the next available engineer.",
);

/*
 * What the SIP voice gateway says by itself while OneUptime does not answer
 * it, and when it still does not (rust/crates/ou-sip-gateway/src/inbound.rs).
 * No policy holds them.
 */
export const SIP_GATEWAY_HOLD_THE_LINE_MESSAGE: string = translationKey(
  "Please hold the line.",
);

export const SIP_GATEWAY_CANNOT_BE_PUT_THROUGH_MESSAGE: string = translationKey(
  "Your call cannot be put through right now. Please try again later.",
);

/*
 * Every message of OneUptime's own a policy can hold or say: the defaults
 * above and what the columns store a new policy with. Stored as a policy's
 * own message, one is still OneUptime's English, and the call says it in
 * the language it is spoken in.
 */
export const ONEUPTIME_INCOMING_CALL_MESSAGES: ReadonlyArray<string> =
  Object.freeze([
    DEFAULT_INCOMING_CALL_GREETING_MESSAGE,
    DEFAULT_INCOMING_CALL_NO_ANSWER_MESSAGE,
    DEFAULT_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE,
    STORED_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE,
    INCOMING_CALL_POLICY_OFF_MESSAGE,
    INCOMING_CALL_NEXT_ENGINEER_MESSAGE,
  ]);

/*
 * Whether a policy's message, as stored, is OneUptime's own English - one a
 * new policy is stored with, the spaces around it let go - rather than
 * words its team wrote.
 */
export function isOneUptimeIncomingCallMessage(
  message: string | null | undefined,
): boolean {
  const words: string = (message || "").trim();

  return Boolean(words) && ONEUPTIME_INCOMING_CALL_MESSAGES.includes(words);
}

/*
 * What a caller hears for one of a policy's messages, in the language the
 * call is spoken in (`translator`, getCallTranslator): the team's own words
 * as written, in whatever language they wrote them; OneUptime's - an
 * emptied message's default, or one kept as a new policy is stored with -
 * worded in the call's language. In English every message reads exactly as
 * it always has.
 */
export function getIncomingCallMessageWords(data: {
  // The policy's own message, as stored.
  message: string | null | undefined;
  // What is said while it is empty.
  defaultMessage: string;
  translator: Translator;
}): string {
  // The team's own words: as stored, exactly as the call always said them.
  if (data.message && !isOneUptimeIncomingCallMessage(data.message)) {
    return data.message;
  }

  const english: string = data.message
    ? data.message.trim()
    : data.defaultMessage;

  return data.translator.translateText(english) || english;
}
