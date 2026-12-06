import { translationKey } from "../Translator";

/*
 * WHETHER TWILIO'S CALLBACKS REACH THIS SERVER, AS ONEUPTIME HEALTH SAYS IT
 * (#12940).
 *
 * Twilio calls OneUptime back for four things: an SMS's delivery status, how
 * a call ended, whether a person or voicemail answered an on-call call, and
 * the key a responder pressed - 1 to acknowledge. On a self-hosted server
 * this breaks in two ways, and each was silent:
 *
 *   - refused: a proxy on the way changed what Twilio signed - a path prefix
 *     added, the query or the body rewritten, X-Twilio-Signature stripped, a
 *     redirect - or HOST, HTTP_PROTOCOL or the auth token changed between a
 *     send and its callbacks. Each callback is answered 403
 *     (TwilioWebhookSignature), and the only trace was a log line.
 *     Every App server counts them in Valkey, by kind, with the last one's
 *     time and why (Server/Utils/TwilioCallbackHealth) - never a token: the
 *     reasons leave every token and auth token out;
 *   - never arriving: the server is private, or HOST cannot be reached from
 *     the internet. Nothing was recorded on OneUptime's side: the SMS stay
 *     at Sending, and the calls at Calling. Read from the logs themselves:
 *     the SMS and calls sent through Twilio in the last day, with a status
 *     callback asked for, that have waited NO_CALLBACK_AFTER_MS or more for
 *     one (Server/Utils/TwilioCallbackHealthReader).
 *
 * Either way a responder who presses 1 is not recorded as acknowledging -
 * Twilio cannot fetch what to say next, and ends the call with its own
 * error - and escalation goes on.
 *
 * What OneUptime Health makes of it:
 *
 *   - one finding a kind of callback refused in the last day
 *     (getRefusedKinds): how many, the last one's time and why. It clears
 *     once a day has gone by with none refused: a callback of a kind
 *     accepted since does not clear it, as a project whose callbacks are
 *     refused - its config holds Twilio's secondary auth token, which
 *     Twilio does not sign with - stays refused while others' go through;
 *   - one finding when callbacks are not reaching the server at all
 *     (isNotReaching): NOT_REACHING_MIN_UNANSWERED or more SMS and calls
 *     have waited for theirs, and nothing has arrived since the newest of
 *     them was sent - no SMS or call sent after it got its status, and no
 *     callback was accepted or refused after it. It clears once callbacks
 *     arrive again.
 *
 * Each is worth a look, and something to fix while on-call calls are in
 * use - a call was placed for an on-call page in the last day - since
 * pressing 1 to acknowledge then does not work. A keypad press refused is
 * always something to fix: it was a responder's acknowledgement.
 *
 * Pure, with no Node or browser APIs.
 */

// The callbacks Twilio makes to OneUptime, as Valkey and the answer name them.
export enum TwilioCallbackKey {
  SmsStatus = "sms-status",
  CallStatus = "call-status",
  CallAnsweringMachine = "call-answering-machine",
  Keypad = "keypad",
}

export const TWILIO_CALLBACK_KEYS: ReadonlyArray<TwilioCallbackKey> = [
  TwilioCallbackKey.Keypad,
  TwilioCallbackKey.CallStatus,
  TwilioCallbackKey.CallAnsweringMachine,
  TwilioCallbackKey.SmsStatus,
];

// How far back refusals are counted, and how long a refused finding stays.
export const TWILIO_CALLBACKS_WINDOW_MS: number = 24 * 60 * 60 * 1000;

/*
 * How long an SMS or a call waits for its status callback before it counts
 * as never getting one: Twilio calls back within seconds of an SMS's status
 * changing, and once a call has ended.
 */
export const NO_CALLBACK_AFTER_MS: number = 30 * 60 * 1000;

// How many SMS and calls with no status callback say callbacks do not arrive.
export const NOT_REACHING_MIN_UNANSWERED: number = 10;

// The longest refusal reason kept and shown.
export const MAX_TWILIO_CALLBACK_REASON_LENGTH: number = 500;

// One kind of callback: what was refused of it in the last day, and when.
export interface TwilioCallbackKindReading {
  kind: TwilioCallbackKey;
  // Refused in the last day, by every App server.
  refused: number;
  // When the last was refused, and why - never with a token.
  lastRefusedAt: string | null;
  lastRefusalReason: string | null;
  // When the last of this kind was accepted.
  lastAcceptedAt: string | null;
}

/*
 * The SMS and calls sent through Twilio in the last day that asked for a
 * status callback, read from their logs.
 */
export interface TwilioCallbacksUnanswered {
  /*
   * Sent between a day and NO_CALLBACK_AFTER_MS ago, and still waiting for
   * their status: SMS at Sending, calls at Calling.
   */
  sms: number;
  calls: number;
  // When the newest of those was sent.
  newestUnansweredAt: string | null;
  // When the newest SMS or call of the last day that got its status was sent.
  newestAnsweredAt: string | null;
}

// What OneUptime Health reads of Twilio's callbacks.
export interface InstallationHealthTwilioCallbacks {
  /*
   * Each kind's refusals, from what every App server writes to Valkey.
   * Null when Valkey could not be read.
   */
  kinds: Array<TwilioCallbackKindReading> | null;
  // Null when the logs could not be read.
  unanswered: TwilioCallbacksUnanswered | null;
  // A call was placed for an on-call page in the last day.
  isOnCallCallsInUse: boolean;
  // When it was read, ISO: what "the last day" counts back from.
  readAt: string;
}

// Each kind's finding: what its refusal stops, with the count's words.
export const TWILIO_CALLBACKS_REFUSED_WORDS: Readonly<
  Record<TwilioCallbackKey, { words: string; one: string; other: string }>
> = {
  [TwilioCallbackKey.Keypad]: {
    words: translationKey(
      "OneUptime refused {{refused}} from Twilio in the last day, the last on {{time}}, so responders who pressed 1 were not recorded as acknowledging and their pages went on escalating. It said: {{reason}}",
    ),
    one: translationKey("{{count}} keypad press"),
    other: translationKey("{{count}} keypad presses"),
  },
  [TwilioCallbackKey.CallStatus]: {
    words: translationKey(
      "OneUptime refused {{refused}} from Twilio in the last day, the last on {{time}}, so it cannot tell whether those calls were answered. It said: {{reason}}",
    ),
    one: translationKey("{{count}} call status"),
    other: translationKey("{{count}} call statuses"),
  },
  [TwilioCallbackKey.CallAnsweringMachine]: {
    words: translationKey(
      "OneUptime refused {{refused}} from Twilio in the last day, the last on {{time}}, so it cannot tell when voicemail answered an on-call call. It said: {{reason}}",
    ),
    one: translationKey("{{count}} answering machine report"),
    other: translationKey("{{count}} answering machine reports"),
  },
  [TwilioCallbackKey.SmsStatus]: {
    words: translationKey(
      "OneUptime refused {{refused}} from Twilio in the last day, the last on {{time}}, so those SMS stay at Sending. It said: {{reason}}",
    ),
    one: translationKey("{{count}} SMS delivery status"),
    other: translationKey("{{count}} SMS delivery statuses"),
  },
};

/*
 * When callbacks are not reaching the server - the finding's title says so
 * - the words for SMS alone, calls alone, and both, and the counts' words.
 */
export const TWILIO_CALLBACKS_NOT_REACHING_WORDS: Readonly<{
  sms: string;
  calls: string;
  both: string;
  smsCount: { one: string; other: string };
  callsCount: { one: string; other: string };
}> = {
  sms: translationKey(
    "{{sms}} sent in the last day got no delivery status from Twilio, the newest sent on {{time}}. SMS stay at Sending, and pressing 1 to acknowledge an on-call call does not work.",
  ),
  calls: translationKey(
    "{{calls}} placed in the last day got no status from Twilio, the newest placed on {{time}}. OneUptime cannot tell whether calls were answered, and pressing 1 to acknowledge an on-call call does not work.",
  ),
  both: translationKey(
    "{{sms}} and {{calls}} sent in the last day got no status from Twilio, the newest sent on {{time}}. SMS stay at Sending, OneUptime cannot tell whether calls were answered, and pressing 1 to acknowledge an on-call call does not work.",
  ),
  smsCount: {
    one: translationKey("{{count}} SMS"),
    other: translationKey("{{count}} SMS"),
  },
  callsCount: {
    one: translationKey("{{count}} call"),
    other: translationKey("{{count}} calls"),
  },
};

// A reason as it is kept and shown: on one line, cut to its longest.
export const readTwilioCallbackReason: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const text: string = value.replace(/\s+/g, " ").trim();

  if (!text) {
    return null;
  }

  return text.length <= MAX_TWILIO_CALLBACK_REASON_LENGTH
    ? text
    : `${text.slice(0, MAX_TWILIO_CALLBACK_REASON_LENGTH - 1).trimEnd()}…`;
};

const timeOf: (value: string | null | undefined) => number | null = (
  value: string | null | undefined,
): number | null => {
  if (!value) {
    return null;
  }

  const time: number = Date.parse(value);

  return Number.isNaN(time) ? null : time;
};

export default class TwilioCallbacksUtil {
  public static isKey(value: unknown): value is TwilioCallbackKey {
    return TWILIO_CALLBACK_KEYS.includes(value as TwilioCallbackKey);
  }

  /*
   * Whether both were read: the refusals, and the SMS and calls waiting
   * for theirs. A check half read is not listed as checked.
   */
  public static isChecked(
    callbacks: InstallationHealthTwilioCallbacks | null | undefined,
  ): boolean {
    return Boolean(callbacks && callbacks.kinds && callbacks.unanswered);
  }

  /*
   * The kinds refused in the last day, in TWILIO_CALLBACK_KEYS' order -
   * keypad presses first: a kind whose last refusal was a day or more
   * before the callbacks were read is over.
   */
  public static getRefusedKinds(
    callbacks: InstallationHealthTwilioCallbacks | null | undefined,
  ): Array<TwilioCallbackKindReading> {
    const kinds: Array<TwilioCallbackKindReading> = callbacks?.kinds || [];
    const readAt: number | null = timeOf(callbacks?.readAt);

    return TWILIO_CALLBACK_KEYS.map(
      (key: TwilioCallbackKey): TwilioCallbackKindReading | undefined => {
        return kinds.find((kind: TwilioCallbackKindReading): boolean => {
          return kind.kind === key;
        });
      },
    ).filter(
      (
        kind: TwilioCallbackKindReading | undefined,
      ): kind is TwilioCallbackKindReading => {
        if (!kind || kind.refused <= 0) {
          return false;
        }

        const lastRefusedAt: number | null = timeOf(kind.lastRefusedAt);

        return (
          lastRefusedAt !== null &&
          (readAt === null ||
            readAt - lastRefusedAt < TWILIO_CALLBACKS_WINDOW_MS)
        );
      },
    );
  }

  /*
   * Whether a kind's refusals are something to fix: a keypad press always
   * - it was an acknowledgement - and a call's while on-call calls are in
   * use.
   */
  public static isRefusalToFix(
    kind: TwilioCallbackKey,
    isOnCallCallsInUse: boolean,
  ): boolean {
    if (kind === TwilioCallbackKey.Keypad) {
      return true;
    }

    return (
      isOnCallCallsInUse &&
      (kind === TwilioCallbackKey.CallStatus ||
        kind === TwilioCallbackKey.CallAnsweringMachine)
    );
  }

  // When the last callback of any kind arrived - accepted or refused - if known.
  public static getLastArrivedAt(
    kinds: Array<TwilioCallbackKindReading> | null,
  ): number | null {
    let last: number | null = null;

    for (const kind of kinds || []) {
      for (const at of [kind.lastAcceptedAt, kind.lastRefusedAt]) {
        const time: number | null = timeOf(at);

        if (time !== null && (last === null || time > last)) {
          last = time;
        }
      }
    }

    return last;
  }

  /*
   * Whether Twilio's callbacks are not reaching the server at all: enough
   * SMS and calls have waited for theirs, and nothing arrived since the
   * newest of them was sent - no SMS or call sent after it got its status,
   * and, where Valkey was read, no callback was accepted or refused after
   * it.
   */
  public static isNotReaching(
    callbacks: InstallationHealthTwilioCallbacks | null | undefined,
  ): boolean {
    const unanswered: TwilioCallbacksUnanswered | null | undefined =
      callbacks?.unanswered;

    if (
      !callbacks ||
      !unanswered ||
      unanswered.sms + unanswered.calls < NOT_REACHING_MIN_UNANSWERED
    ) {
      return false;
    }

    const newestUnansweredAt: number | null = timeOf(
      unanswered.newestUnansweredAt,
    );

    if (newestUnansweredAt === null) {
      return false;
    }

    const newestAnsweredAt: number | null = timeOf(unanswered.newestAnsweredAt);

    if (newestAnsweredAt !== null && newestAnsweredAt > newestUnansweredAt) {
      return false;
    }

    const lastArrivedAt: number | null = TwilioCallbacksUtil.getLastArrivedAt(
      callbacks.kinds,
    );

    return lastArrivedAt === null || lastArrivedAt <= newestUnansweredAt;
  }
}
