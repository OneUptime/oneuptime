import { getRetentionLengthText } from "./ResolvedRecordRetentionLimitsCopy";
import {
  KEEP_EVERY_LOG,
  RetentionLengthChoices,
  isLogRetentionOn,
  readLogRetentionInDays,
} from "Common/Types/Retention/LogRetention";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";

/*
 * HOW LONG THIS SERVER KEEPS ITS NOTIFICATION AND RUN LOGS (issue #12202,
 * Types/Retention/LogRetention), the words of Admin Dashboard > Settings >
 * Data Retention's "Notification and Run Logs" card: a length for each kind,
 * picked from its choices, or Forever - empty, which keeps every log of the
 * kind. A server starts at 30 days and 90 days. Drawn only where billing is
 * off: OneUptime Cloud keeps its own windows, whatever these say.
 *
 * Kept free of React so the card and its tests read these exact strings.
 * Every string is a whole sentence or a whole name, wrapped in
 * translationKey() so AdminOwnPagesStringsLocales finds it, and worded in
 * each of the Admin Dashboard's locale files; a length is the Data
 * Retention page's own ("30 days", "1 year"), never put into a sentence.
 */

export const LOG_RETENTION_CARD_TEST_ID: string = "log-retention";

export const LogRetentionCopy: {
  title: string;
  description: string;
  editButton: string;
  notificationLogsTitle: string;
  notificationLogsDescription: string;
  runLogsTitle: string;
  runLogsDescription: string;
  forever: string;
} = {
  title: translationKey("Notification and Run Logs"),
  description: translationKey(
    "How long this server keeps the logs of what its projects sent and ran. Older logs are deleted every day and can't be brought back.",
  ),
  editButton: translationKey("Edit Log Retention"),
  notificationLogsTitle: translationKey("Notification Logs"),
  notificationLogsDescription: translationKey(
    "What projects sent: emails, SMS, calls, push notifications, webhooks, and WhatsApp, Telegram and workspace messages.",
  ),
  runLogsTitle: translationKey("Run Logs"),
  runLogsDescription: translationKey(
    "Workflow runs, on-call policy runs and the pages they sent, data pipeline runs and AI Logs.",
  ),
  // The pick that keeps every log, and what an empty length shows.
  forever: translationKey("Forever"),
};

// "Forever", in the reader's words.
const getForeverText: (translator: Translator) => string = (
  translator: Translator,
): string => {
  return (
    translator.translateText(LogRetentionCopy.forever) ||
    LogRetentionCopy.forever
  );
};

/*
 * A kind's picks, in the reader's words: Forever, then its lengths, shortest
 * first. Forever is a pick of its own, first as the limits card's No limit
 * is, so keeping every log is chosen from the list rather than found behind
 * the field's clear button; it saves 0 (KEEP_EVERY_LOG), which the server
 * stores as empty. An empty field still reads Forever, its placeholder.
 */
export const getLogRetentionOptions: (
  policy: RetentionLengthChoices,
  translator: Translator,
) => Array<DropdownOption> = (
  policy: RetentionLengthChoices,
  translator: Translator,
): Array<DropdownOption> => {
  return [
    {
      value: KEEP_EVERY_LOG,
      label: getForeverText(translator),
      // Worded here, whole: drawn as it is, the page's way.
      isUserContent: true,
      isInPageDirection: true,
    },
    ...policy.choicesInDays.map((days: number): DropdownOption => {
      return {
        value: days,
        label: getRetentionLengthText(days, translator),
        isUserContent: true,
        isInPageDirection: true,
      };
    }),
  ];
};

// What a kind's length shows: "30 days", "1 year", or Forever for an empty one.
export const getLogRetentionText: (
  policy: RetentionLengthChoices,
  value: unknown,
  translator: Translator,
) => string = (
  policy: RetentionLengthChoices,
  value: unknown,
  translator: Translator,
): string => {
  const days: number = readLogRetentionInDays(policy, value);

  if (!isLogRetentionOn(days)) {
    return getForeverText(translator);
  }

  return getRetentionLengthText(days, translator);
};

export default LogRetentionCopy;
