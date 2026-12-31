import { HELD, SKIPPED } from "Common/Types/Notification/NotificationLogStatus";
import UserNotificationStatus from "Common/Types/UserNotification/UserNotificationStatus";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";

/*
 * A CALL THAT RANG AND WAS NOT PICKED UP, AS THE LISTS DRAW IT.
 *
 * Twilio tells how each call of a page ended (the notification server's
 * call status callback): one that rang out, or found the line busy, is
 * stored with the status "Not Answered" (UserNotificationStatus.NotAnswered).
 * User Settings > On-Call Logs > Timeline draws its pill, and offers it in
 * its status filter, as "Not answered" - the words the Dashboard's other
 * call lists use, which every language has.
 */
export const NOT_ANSWERED_STATUS_LABEL: string = "Not answered";

/*
 * What the lists call a status they store under another word: "Not Answered",
 * and "Held" and "Skipped" as what a message is, one that waits for its
 * summary and one that was never sent. The bare words are a figure's and a
 * step's.
 */
const LABEL_OF_STATUS: Record<string, string> = {
  [UserNotificationStatus.NotAnswered]: NOT_ANSWERED_STATUS_LABEL,
  [UserNotificationStatus.Held]: HELD,
  [UserNotificationStatus.Skipped]: SKIPPED,
};

// A status filter's options, each by the word the lists draw.
export function withNotificationStatusLabels(
  options: Array<DropdownOption>,
): Array<DropdownOption> {
  return options.map((option: DropdownOption): DropdownOption => {
    return {
      ...option,
      label: LABEL_OF_STATUS[option.value.toString()] || option.label,
    };
  });
}
