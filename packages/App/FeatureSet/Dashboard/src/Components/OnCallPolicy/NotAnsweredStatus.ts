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
 * A status filter's options, the stored "Not Answered" labelled "Not
 * answered", and "Held" and "Skipped" labelled as what a message is: one that
 * waits for its summary, and one that was never sent. The bare words are a
 * figure's and a step's.
 */
export function withNotificationStatusLabels(
  options: Array<DropdownOption>,
): Array<DropdownOption> {
  return options.map((option: DropdownOption): DropdownOption => {
    switch (option.value) {
      case UserNotificationStatus.NotAnswered:
        return { ...option, label: NOT_ANSWERED_STATUS_LABEL };
      case UserNotificationStatus.Held:
        return { ...option, label: HELD };
      case UserNotificationStatus.Skipped:
        return { ...option, label: SKIPPED };
      default:
        return option;
    }
  });
}
