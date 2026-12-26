import { RefusalWithValues } from "../Exception/RefusalWithValues";
import { translationKey } from "../Translator";

/*
 * WHAT WENT WRONG IN A COST REPORT'S LAST SEND (#17781): the `errors` of its
 * lastSendResult.
 *
 * A report that could not be read, or not for everyone, is tried again every
 * minute until its next one is due. The send says so of each reader who is
 * still without it, and the send after it says of one that was given up.
 * The server writes the sentences in English (cloud_cost_reports/run.rs and
 * sender.rs). Each is a key of the Dashboard's locales; one with a value in
 * it is read back around the value (Common/UI/Utils/ErrorInSentence). An
 * address's or a mail server's own answer is said as it came.
 *
 * Imports nothing but the refusal and the Translator: ErrorInSentence is in
 * every page's first load. React-free and server-safe.
 */
export const CLOUD_COST_REPORT_NOT_READ: ReadonlyArray<string> = [
  translationKey(
    "The report could not be read. OneUptime tries again every minute until the next one is due.",
  ),
  translationKey(
    "The report for its addresses and channels could not be read. OneUptime tries again every minute until the next one is due.",
  ),
];

export const CLOUD_COST_REPORT_SEND_ERRORS: ReadonlyArray<RefusalWithValues> = [
  {
    template: translationKey(
      "{{who}}: The report could not be read. OneUptime tries again every minute until the next one is due.",
    ),
    terms: [],
  },
  {
    template: translationKey(
      "{{channel}}: Its Microsoft Teams team could not be read. OneUptime tries again every minute until the next one is due.",
    ),
    terms: [],
  },
  {
    template: translationKey(
      "The report that was due on {{date}} did not reach everyone before this one was due.",
    ),
    terms: [],
  },
];

// What went wrong in a send, as the server wrote it.
export const getCloudCostReportSendErrors: (
  lastSendResult: Record<string, unknown> | null | undefined,
) => Array<string> = (
  lastSendResult: Record<string, unknown> | null | undefined,
): Array<string> => {
  const errors: unknown = lastSendResult?.["errors"];

  return Array.isArray(errors)
    ? errors.filter((error: unknown): error is string => {
        return typeof error === "string";
      })
    : [];
};

/*
 * Whether a send reached anyone. One that did not leaves the report's
 * lastSentAt at the last send that did.
 */
export const hasCloudCostReportReachedAnyone: (
  lastSendResult: Record<string, unknown>,
) => boolean = (lastSendResult: Record<string, unknown>): boolean => {
  return ["people", "groupSections", "addresses", "channels"].some(
    (reached: string): boolean => {
      return Number(lastSendResult[reached]) > 0;
    },
  );
};
