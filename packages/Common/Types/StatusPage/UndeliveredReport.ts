import { RefusalWithValues } from "../Exception/RefusalWithValues";
import { translationKey } from "../Translator";

/*
 * THE LAST REPORT OF A STATUS PAGE THAT DID NOT REACH EVERY SUBSCRIBER
 * (#17781).
 *
 * A report that cannot be sent when it is due, or not to everyone, is tried
 * again every minute until the page's next one is due. Meanwhile, and after
 * it was given up, the server answers GET
 * /status-page/undelivered-report/:statusPageId with when it was due, what
 * keeps it from them, and whether it was given up - or {} when every report
 * arrived - and the page's Email Reports card says so.
 *
 * What keeps it from them comes as one of the English sentences below, which
 * the server writes (undelivered_reports.rs). Each is a key of the
 * Dashboard's locales; the one with a mail server's problem in it is read
 * back around that problem (Common/UI/Utils/ErrorInSentence).
 *
 * Imports nothing but the refusal and the Translator: ErrorInSentence is in
 * every page's first load. React-free and server-safe.
 */
export interface UndeliveredReport {
  // When it was due.
  dueAt: string;
  // What keeps it from them, in English.
  problem: string;
  // It is not tried again: the page's next report was due.
  isGivenUp: boolean;
}

export const UNDELIVERED_REPORT_PROBLEMS: ReadonlyArray<string> = [
  translationKey("The report's figures could not be read."),
  translationKey("Sending the report ended before its last subscriber."),
];

export const REPORT_MAIL_SERVER_PROBLEM: RefusalWithValues = {
  template: translationKey(
    "The status page's own mail server cannot be used: {{problem}}.",
  ),
  terms: [],
};

export const REPORT_DELIVERY_PROBLEMS: ReadonlyArray<RefusalWithValues> = [
  {
    template: translationKey(
      "The report did not reach any subscriber: {{problem}}.",
    ),
    terms: [],
  },
  {
    template: translationKey(
      "1 subscriber did not receive the report: {{problem}}.",
    ),
    terms: [],
  },
  {
    template: translationKey(
      "{{count}} subscribers did not receive the report: {{problem}}.",
    ),
    terms: [],
  },
];

// The server's answer. Null when every report reached every subscriber.
export const readUndeliveredReport: (
  answer: Record<string, unknown>,
) => UndeliveredReport | null = (
  answer: Record<string, unknown>,
): UndeliveredReport | null => {
  const dueAt: unknown = answer["dueAt"];
  const problem: unknown = answer["problem"];

  if (typeof dueAt !== "string" || typeof problem !== "string") {
    return null;
  }

  return {
    dueAt: dueAt,
    problem: problem,
    isGivenUp: answer["isGivenUp"] === true,
  };
};
