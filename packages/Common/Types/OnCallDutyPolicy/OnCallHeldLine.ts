import { formatAwayUntil } from "./AwayTimelineMessage";
import { OnCallPageChannel } from "./OnCallPageChannel";

/*
 * THE LINE OF A PAGE WHOSE SMS OR CALL WAS HELD (#14381).
 *
 * A project may limit how many SMS messages and calls its pages send one
 * person within a few minutes. In an alert storm, further ones are held, and
 * one summary goes out in their place. The line says both, the reason first
 * and what became of the page second, and it is the same line wherever
 * somebody looks: on the notification, on the person's page, on the step of
 * the run that paged them, and in the log of SMS messages or calls:
 *
 *   SMS held, as this person had reached the project's limit (10 in 5 min). It went out at 2026-12-29 14:05 UTC, in one summary of 12 pages.
 *
 * The server writes it (ou_notifications::held_messages). This builds it
 * the same way and reads it back into what it says, for the Dashboard to say
 * in the reader's language and time (OnCallLogLineWords). A line that reads
 * back must be the very line these values write, so another one, or one that
 * was cut, is not read at all.
 */

export type OnCallHeldChannel = OnCallPageChannel.SMS | OnCallPageChannel.Call;

export enum OnCallHeldOutcome {
  // Its summary is still to go out, at the earliest at `at`.
  Waiting = "Waiting",
  /*
   * Its summary did not go out so far: `words` say why. It is tried again, at
   * the earliest at `at`.
   */
  NotSentYet = "NotSentYet",
  // A summary told of it and of so many pages in all.
  SentInSummary = "SentInSummary",
  // The same by email: the person had no number left that it could go to.
  SentByEmail = "SentByEmail",
  // Nothing else was held, so the page itself went out.
  SentItself = "SentItself",
  // Nobody needed it any more once its summary was due.
  NotNeeded = "NotNeeded",
  // Its summary did not go out, or did not arrive: `words` say why.
  NotDelivered = "NotDelivered",
  // The call with its summary ended without an answer: `words` say how.
  NotAnswered = "NotAnswered",
}

export interface OnCallHeldLine {
  channel: OnCallHeldChannel;
  // The project's limit then: so many messages of the channel in so many minutes.
  limit: number;
  minutes: number;
  outcome: OnCallHeldOutcome;
  at?: Date | undefined;
  pages?: number | undefined;
  words?: string | undefined;
}

const HELD_CHANNELS: Readonly<Record<string, OnCallHeldChannel>> = {
  SMS: OnCallPageChannel.SMS,
  Call: OnCallPageChannel.Call,
};

const REASON: RegExp =
  /^(SMS|Call) held, as this person had reached the project's limit \((\d+) in (\d+) min\)\. ([\s\S]+)$/;

const MOMENT: string = "(\\d{4}-\\d{2}-\\d{2}) (\\d{2}:\\d{2}) UTC";

// What each outcome says, as a pattern: its moment first, then its pages.
const OUTCOMES: ReadonlyArray<[OnCallHeldOutcome, RegExp]> = [
  [
    OnCallHeldOutcome.Waiting,
    new RegExp(`^It goes out in one summary soon after ${MOMENT}\\.$`),
  ],
  [
    OnCallHeldOutcome.SentInSummary,
    new RegExp(
      `^It went out at ${MOMENT}, in one summary of (\\d+) pages?\\.$`,
    ),
  ],
  [
    OnCallHeldOutcome.SentByEmail,
    new RegExp(
      `^It went out by email at ${MOMENT}, in one summary of (\\d+) pages?, as `,
    ),
  ],
  [
    OnCallHeldOutcome.SentItself,
    new RegExp(
      `^There was nothing else to sum up, so the page itself went out at ${MOMENT}\\.$`,
    ),
  ],
];

const NOT_SENT_YET: RegExp = new RegExp(
  `^Its summary was not sent yet\\. OneUptime tries again soon after ${MOMENT}\\. Last try: ([\\s\\S]*)$`,
);
const NOT_NEEDED: string =
  "Nobody needed it any more once its summary was due, so it was not sent.";
const NOT_DELIVERED: string = "Its summary was not delivered. ";
const NOT_ANSWERED: string = "It went out in one summary. ";

function getOutcomeSentence(held: OnCallHeldLine): string {
  const at: string = formatAwayUntil(held.at || new Date(0));
  const pages: string = `${held.pages || 0} ${held.pages === 1 ? "page" : "pages"}`;

  switch (held.outcome) {
    case OnCallHeldOutcome.Waiting:
      return `It goes out in one summary soon after ${at}.`;
    case OnCallHeldOutcome.NotSentYet:
      return `Its summary was not sent yet. OneUptime tries again soon after ${at}. Last try: ${held.words || ""}`;
    case OnCallHeldOutcome.SentInSummary:
      return `It went out at ${at}, in one summary of ${pages}.`;
    case OnCallHeldOutcome.SentByEmail:
      return `It went out by email at ${at}, in one summary of ${pages}, as OneUptime had no phone number left to reach this person on.`;
    case OnCallHeldOutcome.SentItself:
      return `There was nothing else to sum up, so the page itself went out at ${at}.`;
    case OnCallHeldOutcome.NotNeeded:
      return NOT_NEEDED;
    case OnCallHeldOutcome.NotDelivered:
      return `${NOT_DELIVERED}${held.words || ""}`;
    case OnCallHeldOutcome.NotAnswered:
      return `${NOT_ANSWERED}${held.words || ""}`;
  }
}

export function getOnCallHeldLine(held: OnCallHeldLine): string {
  return `${held.channel === OnCallPageChannel.SMS ? "SMS" : "Call"} held, as this person had reached the project's limit (${held.limit} in ${held.minutes} min). ${getOutcomeSentence(held)}`;
}

type Outcome = Pick<OnCallHeldLine, "outcome" | "at" | "pages" | "words">;

// The moment that a pattern with a MOMENT found first.
function readMoment(match: RegExpExecArray): Date {
  return new Date(`${match[1]}T${match[2]}:00Z`);
}

function readOutcome(sentence: string): Outcome | null {
  if (sentence === NOT_NEEDED) {
    return { outcome: OnCallHeldOutcome.NotNeeded };
  }

  if (sentence.startsWith(NOT_DELIVERED)) {
    return {
      outcome: OnCallHeldOutcome.NotDelivered,
      words: sentence.slice(NOT_DELIVERED.length),
    };
  }

  if (sentence.startsWith(NOT_ANSWERED)) {
    return {
      outcome: OnCallHeldOutcome.NotAnswered,
      words: sentence.slice(NOT_ANSWERED.length),
    };
  }

  const notSentYet: RegExpExecArray | null = NOT_SENT_YET.exec(sentence);

  if (notSentYet) {
    return {
      outcome: OnCallHeldOutcome.NotSentYet,
      at: readMoment(notSentYet),
      words: notSentYet[3] || "",
    };
  }

  for (const [outcome, pattern] of OUTCOMES) {
    const match: RegExpExecArray | null = pattern.exec(sentence);

    if (match) {
      return {
        outcome: outcome,
        at: readMoment(match),
        ...(match[3] ? { pages: Number(match[3]) } : {}),
      };
    }
  }

  return null;
}

// What the line of a held page says; null for any other line.
export function readOnCallHeldLine(line: string): OnCallHeldLine | null {
  const match: RegExpExecArray | null = REASON.exec(line);
  const channel: OnCallHeldChannel | undefined =
    HELD_CHANNELS[match?.[1] || ""];
  const outcome: Outcome | null = match ? readOutcome(match[4]!) : null;

  if (!match || !channel || !outcome) {
    return null;
  }

  const held: OnCallHeldLine = {
    channel: channel,
    limit: Number(match[2]),
    minutes: Number(match[3]),
    ...outcome,
  };

  return getOnCallHeldLine(held) === line ? held : null;
}
